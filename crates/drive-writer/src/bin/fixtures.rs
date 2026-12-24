//! drive-fixtures: generates the reader conformance fixtures.
//!
//! The fixtures are archives that the native writer wrote, damaged copies
//! of them, name fixtures, hostile path fixtures and known-answer vectors.
//! `fixtures/manifest.json` lists each case with the command to run and the
//! expected outcome. Every reader runs the same cases. Keys and age
//! ciphertext are random, so the archives are generated once and committed.
//!
//! Usage: drive-fixtures <output directory>
//!        drive-fixtures --add <fixtures directory>
//!
//! With `--add`, the fixtures that are there stay as they are, byte for
//! byte: every reader must go on reading them. Only cases whose name the
//! manifest lacks are made.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use drive_archive::crypto::{Identity, Recipient, SigningKey};
use drive_archive::model::{
    caps, AuthorityChange, Bootstrap, CatalogKeyEnvelope, Continuation, Envelope, Grant,
    KeyEnvelopeRecord, OpKind, Operation, RecipientKind, Revision, RevisionBody, SignedAuthority,
    StorageRoot,
};
use drive_archive::record::{self, RecordType};
use drive_archive::{encoding, layout, Digest, Id};
use drive_writer::state::DeviceState;
use drive_writer::{create_vault, Session, StagedVersion};
use serde_json::{json, Value};

const SEGMENT: usize = 64 * 1024;
const WINDOW: u64 = 16 * 1024;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Base {
    dir: PathBuf,
    state_json: Vec<u8>,
    /// Expected restored files for a full restore with trash.
    expected: BTreeMap<String, String>,
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, dir] = args.as_slice() {
        if flag == "--add" {
            return add(Path::new(dir));
        }
    }
    let out = PathBuf::from(
        args.first()
            .ok_or("usage: drive-fixtures [--add] <directory>")?,
    );
    if out.exists() {
        return Err(format!(
            "{} exists; remove it first, fixtures are generated into a new directory",
            out.display()
        )
        .into());
    }
    fs::create_dir_all(out.join("archives"))?;
    let mut cases: Vec<Value> = Vec::new();

    let base = history_archive(&out)?;
    history_cases(&out, &base, &mut cases)?;
    damage_cases(&out, &base, &mut cases)?;
    history_damage_cases(&out, &base, &mut cases)?;
    names_cases(&out, &mut cases)?;
    hostile_cases(&out, &mut cases)?;
    kit_cases(&out, &base, &mut cases)?;
    snapshot_cases(&out, &base, &mut cases)?;
    keys_cases(&out, &mut cases)?;
    known_answers(&out)?;
    later_cases(&out, &mut cases)?;

    let manifest = json!({
        "format": "drive-reader-fixtures/1",
        "note": "Paths are relative to this file. Run each case with every reader, from the directory of this file; {output} is a fresh empty directory. expect.files lists every regular file below {output}, except the .drive-restore journal folder, with its BLAKE3 digest.",
        "cases": cases,
    });
    fs::write(
        out.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    println!(
        "wrote {} cases to {}",
        manifest["cases"].as_array().map_or(0, Vec::len),
        out.display()
    );
    Ok(())
}

/// Adds the cases that the manifest lacks. The other archives, whose keys
/// are random, stay as they are.
fn add(out: &Path) -> Result<()> {
    let path = out.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path)?)?;
    let mut cases = manifest["cases"].as_array().ok_or("no cases")?.clone();
    let before = cases.len();
    if !cases.iter().any(|c| c["name"] == "keys-new-kit") {
        keys_cases(out, &mut cases)?;
    }
    later_cases(out, &mut cases)?;
    println!("added {} cases to {}", cases.len() - before, out.display());
    manifest["cases"] = json!(cases);
    fs::write(&path, serde_json::to_vec_pretty(&manifest)?)?;
    freeze(out, &cases)
}

/// Adds the new files and cases to the list of those that never change. What
/// is listed already stays as it is.
fn freeze(out: &Path, cases: &[Value]) -> Result<()> {
    fn walk(root: &Path, dir: &Path, lines: &mut Vec<(String, String)>) -> Result<()> {
        for e in fs::read_dir(dir)? {
            let path = e?.path();
            if path.is_dir() {
                walk(root, &path, lines)?;
            } else {
                let rel = path.strip_prefix(root)?.to_str().ok_or("name")?;
                lines.push((format!("file {rel}"), b3(&fs::read(&path)?)));
            }
        }
        Ok(())
    }
    let mut lines = Vec::new();
    walk(out, &out.join("archives"), &mut lines)?;
    walk(out, &out.join("kat"), &mut lines)?;
    for c in cases {
        let name = c["name"].as_str().ok_or("name")?;
        let key = format!("case {name}");
        lines.push((key, format!("exit {}", c["expect"]["exit"])));
    }
    lines.sort();
    let path = out.join("frozen.txt");
    let known = fs::read_to_string(&path).unwrap_or_default();
    let mut all: BTreeMap<String, String> = lines.into_iter().collect();
    for line in known.lines() {
        let (key, value) = line.split_once(" = ").ok_or("frozen.txt")?;
        all.insert(key.into(), value.into());
    }
    let text: String = all.iter().map(|(k, v)| format!("{k} = {v}\n")).collect();
    fs::write(&path, text)?;
    Ok(())
}

fn b3(data: &[u8]) -> String {
    Digest::of(data).hex()
}

fn session(store: &Path, state: DeviceState) -> Result<Session> {
    let mut s = drive_writer::open(store, state)?;
    s.segment_bytes = SEGMENT;
    s.window_bytes = WINDOW;
    Ok(s)
}

fn reopen(store: &Path, state_json: &[u8]) -> Result<Session> {
    session(store, serde_json::from_slice(state_json)?)
}

fn write_kit(dir: &Path, kit: &drive_archive::kit::Kit) -> Result<()> {
    fs::write(dir.join("vault.kit"), kit.render(None, None))?;
    Ok(())
}

fn bytes(seed: u8, len: usize) -> Vec<u8> {
    // A fixed pseudo-random pattern, so the expected digests are stable.
    let mut x: u32 = 0x9e37_79b9 ^ seed as u32;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 24) as u8
        })
        .collect()
}

fn create_file(s: &mut Session, parent: Id, name: &[u8], data: &[u8], mtime_s: i64) -> Result<Id> {
    let staged = s.stage_bytes(
        data,
        mtime_s * 1_000_000_000,
        &String::from_utf8_lossy(name),
    )?;
    let id = Id::random();
    let mut op = Operation::new(OpKind::CreateFile, id);
    op.parent_id = Some(parent);
    op.name = Some(name.to_vec());
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    s.commit(vec![op], &[staged])?;
    Ok(id)
}

fn add_version(s: &mut Session, node: Id, data: &[u8], mtime_s: i64) -> Result<StagedVersion> {
    let staged = s.stage_bytes(data, mtime_s * 1_000_000_000, "")?;
    let mut op = Operation::new(OpKind::AddVersion, node);
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    s.commit(vec![op], std::slice::from_ref(&staged))?;
    Ok(staged)
}

fn folder(s: &mut Session, parent: Id, name: &[u8]) -> Result<Id> {
    let id = Id::random();
    let mut op = Operation::new(OpKind::CreateFolder, id);
    op.parent_id = Some(parent);
    op.name = Some(name.to_vec());
    op.mtime_ns = Some(1_700_000_000 * 1_000_000_000);
    s.commit(vec![op], &[])?;
    Ok(id)
}

/// The writer archive: folders, an empty folder, an empty file, a small
/// file, a multi-segment file, and one file that is renamed, moved,
/// updated twice and trashed. One file gets a version restore.
fn history_archive(out: &Path) -> Result<Base> {
    let dir = out.join("archives/history");
    fs::create_dir_all(&dir)?;
    let store = dir.join("store");
    let created = create_vault(&store, "fixture writer")?;
    write_kit(&dir, &created.kit)?;
    let mut s = session(&store, created.state)?;
    let root = s.state.root();
    let mut expected = BTreeMap::new();

    let docs = folder(&mut s, root, b"Documents")?;
    let _empty_folder = folder(&mut s, docs, b"Empty folder")?;
    let photos = folder(&mut s, root, b"Photos")?;
    create_file(&mut s, docs, b"empty.txt", b"", 1_700_000_100)?;
    expected.insert("Documents/empty.txt".into(), b3(b""));
    let small = b"a small file\n".to_vec();
    create_file(&mut s, docs, b"small.txt", &small, 1_700_000_200)?;
    expected.insert("Documents/small.txt".into(), b3(&small));
    let big = bytes(1, 3 * SEGMENT + 12_345);
    create_file(&mut s, photos, b"large.bin", &big, 1_700_000_300)?;
    expected.insert("Photos/large.bin".into(), b3(&big));

    // A file that is renamed, moved, updated twice and trashed.
    let v1 = b"report version 1\n".to_vec();
    let report = create_file(&mut s, docs, b"report.txt", &v1, 1_700_000_400)?;
    s.rename("/Documents/report.txt", "final report.txt")?;
    let rename_revision = s.head().0;
    s.move_to("/Documents/final report.txt", "/Photos")?;
    let v2 = b"report version 2\n".to_vec();
    add_version(&mut s, report, &v2, 1_700_000_500)?;
    let v3 = b"report version 3, longer\n".to_vec();
    add_version(&mut s, report, &v3, 1_700_000_600)?;
    s.trash("/Photos/final report.txt")?;
    let n = &s.catalog.nodes[&report];
    let revs: Vec<u64> = n.versions.iter().map(|v| v.revision).collect();
    expected.insert("Restored trash/final report.txt".into(), b3(&v3));
    expected.insert(
        format!("Restored trash/final report (rev {}).txt", revs[0]),
        b3(&v1),
    );
    expected.insert(
        format!("Restored trash/final report (rev {}).txt", revs[1]),
        b3(&v2),
    );

    // A file with a version restore: the first version is current again.
    let n1 = b"notes 1\n".to_vec();
    let notes = create_file(&mut s, docs, b"notes.md", &n1, 1_700_000_700)?;
    let n2 = b"notes 2\n".to_vec();
    add_version(&mut s, notes, &n2, 1_700_000_800)?;
    let first = s.catalog.nodes[&notes].versions[0].revision;
    let second = s.catalog.nodes[&notes].versions[1].revision;
    s.restore_version("/Documents/notes.md", first)?;
    expected.insert("Documents/notes.md".into(), b3(&n1));
    expected.insert(format!("Documents/notes (rev {second}).md"), b3(&n2));
    expected.insert("restore-name-map.json".into(), String::new());

    let state_json = serde_json::to_vec(&s.state)?;
    fs::write(
        dir.join("head.txt"),
        format!("{}\n{rename_revision}\n", s.head().0),
    )?;
    // The checkpoint of the full head, for the replayed old head case.
    fs::write(dir.join("head.checkpoint"), s.checkpoint())?;
    Ok(Base {
        dir,
        state_json,
        expected,
    })
}

fn case(name: &str, reader_cmd: &str, args: Vec<&str>, exit: i32) -> Value {
    json!({ "name": name, "command": reader_cmd, "args": args, "expect": { "exit": exit } })
}

fn history_cases(_out: &Path, base: &Base, cases: &mut Vec<Value>) -> Result<()> {
    let k = "archives/history/vault.kit";
    let src = "archives/history/store";
    let mut c = case(
        "history-restore-all",
        "restore",
        vec![
            "--key-file",
            k,
            "--source",
            src,
            "--output",
            "{output}",
            "--include-trash",
        ],
        0,
    );
    let files: BTreeMap<String, Value> = base
        .expected
        .iter()
        .map(|(p, d)| (p.clone(), if d.is_empty() { Value::Null } else { json!(d) }))
        .collect();
    c["expect"]["files"] = json!(files);
    c["description"] = json!("Every folder, file, retained version and trashed file restores with exact bytes; null digests are checked for presence only.");
    cases.push(c);
    cases.push(case(
        "history-inspect",
        "inspect",
        vec!["--key-file", k, "--source", src],
        0,
    ));
    cases.push(case(
        "history-list",
        "list",
        vec!["--key-file", k, "--source", src],
        0,
    ));
    cases.push(case(
        "history-verify-full",
        "verify",
        vec!["--key-file", k, "--source", src, "--full"],
        0,
    ));
    let mut c = case(
        "history-restore-current-only",
        "restore",
        vec![
            "--key-file",
            k,
            "--source",
            src,
            "--output",
            "{output}",
            "--current-only",
        ],
        0,
    );
    let mut files = BTreeMap::new();
    for p in [
        "Documents/empty.txt",
        "Documents/small.txt",
        "Photos/large.bin",
        "Documents/notes.md",
    ] {
        files.insert(p.to_string(), json!(base.expected[p]));
    }
    c["expect"]["files"] = json!(files);
    cases.push(c);
    let mut c = case(
        "history-restore-twice-changes-nothing",
        "restore",
        vec![
            "--key-file",
            k,
            "--source",
            src,
            "--output",
            "{output}",
            "--include-trash",
        ],
        0,
    );
    c["repeat"] = json!(2);
    c["expect"]["stdoutContains"] = json!(" 0 changes");
    cases.push(c);
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            fs::copy(e.path(), &target)?;
        }
    }
    Ok(())
}

fn copy_case(out: &Path, base: &Base, name: &str) -> Result<PathBuf> {
    let dir = out.join("archives").join(name);
    copy_dir(&base.dir.join("store"), &dir.join("store"))?;
    fs::copy(base.dir.join("vault.kit"), dir.join("vault.kit"))?;
    Ok(dir)
}

/// The segment objects of the large file, in manifest order.
fn large_segments(store: &Path, base: &Base) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let s = reopen(store, &base.state_json)?;
    let id = s.catalog.lookup("/Photos/large.bin").ok_or("large.bin")?;
    let node = &s.catalog.nodes[&id];
    let m = &s.archive.manifests[&node.current_version().ok_or("version")?.manifest_digest];
    let vault = s.state.vault();
    let large: Vec<PathBuf> = m
        .manifest
        .segments
        .iter()
        .map(|seg| store.join(layout::object_key(&vault, &seg.object_id)))
        .collect();
    let small_id = s.catalog.lookup("/Documents/small.txt").ok_or("small")?;
    let sm = &s.archive.manifests[&s.catalog.nodes[&small_id]
        .current_version()
        .ok_or("version")?
        .manifest_digest];
    let other: Vec<PathBuf> = sm
        .manifest
        .segments
        .iter()
        .map(|seg| store.join(layout::object_key(&vault, &seg.object_id)))
        .collect();
    Ok((large, other))
}

fn damage_cases(out: &Path, base: &Base, cases: &mut Vec<Value>) -> Result<()> {
    let damage = |name: &str, exit: i32, desc: &str, cases: &mut Vec<Value>| {
        let mut c = case(
            name,
            "restore",
            vec![
                "--key-file",
                &format!("archives/{name}/vault.kit"),
                "--source",
                &format!("archives/{name}/store"),
                "--output",
                "{output}",
                "--path",
                "/Photos/large.bin",
            ],
            exit,
        );
        c["description"] = json!(desc);
        c["expect"]["absent"] = json!(["large.bin"]);
        cases.push(c);
    };

    let dir = copy_case(out, base, "damage-changed-byte")?;
    let (large, _) = large_segments(&dir.join("store"), base)?;
    let mut b = fs::read(&large[1])?;
    let mid = b.len() / 2;
    b[mid] ^= 0x01;
    fs::write(&large[1], b)?;
    damage(
        "damage-changed-byte",
        22,
        "One byte of the second segment object is changed.",
        cases,
    );

    let dir = copy_case(out, base, "damage-truncated-segment")?;
    let (large, _) = large_segments(&dir.join("store"), base)?;
    let b = fs::read(&large[2])?;
    fs::write(&large[2], &b[..b.len() - 100])?;
    damage(
        "damage-truncated-segment",
        22,
        "The third segment object is cut by 100 bytes.",
        cases,
    );

    let dir = copy_case(out, base, "damage-reordered-segments")?;
    let (large, _) = large_segments(&dir.join("store"), base)?;
    let (a, b) = (fs::read(&large[0])?, fs::read(&large[1])?);
    fs::write(&large[0], &b)?;
    fs::write(&large[1], &a)?;
    damage(
        "damage-reordered-segments",
        22,
        "The first two segment objects are swapped.",
        cases,
    );

    let dir = copy_case(out, base, "damage-substituted-segment")?;
    let (large, other) = large_segments(&dir.join("store"), base)?;
    fs::copy(&other[0], &large[1])?;
    damage(
        "damage-substituted-segment",
        22,
        "The second segment object is replaced by a valid segment of another version.",
        cases,
    );

    let dir = copy_case(out, base, "damage-missing-object")?;
    let (large, _) = large_segments(&dir.join("store"), base)?;
    fs::remove_file(&large[3])?;
    damage(
        "damage-missing-object",
        20,
        "The last segment object is deleted.",
        cases,
    );

    // A damaged copy in one source and a good copy in another: the reader
    // prefers the verified copy and succeeds.
    let dir = copy_case(out, base, "damage-one-replica")?;
    let (large, _) = large_segments(&dir.join("store"), base)?;
    fs::write(&large[1], b"garbage")?;
    let mut c = case(
        "damage-one-replica",
        "restore",
        vec![
            "--key-file",
            "archives/damage-one-replica/vault.kit",
            "--source",
            "archives/damage-one-replica/store",
            "--source",
            "archives/history/store",
            "--output",
            "{output}",
            "--path",
            "/Photos/large.bin",
        ],
        0,
    );
    c["description"] = json!(
        "The first source holds a damaged copy of one segment, the second source a good copy."
    );
    c["expect"]["files"] = json!({ "large.bin": base.expected["Photos/large.bin"] });
    cases.push(c);
    Ok(())
}

/// The revision record files of a store, by revision number.
fn revision_files(store: &Path, vault: &Id) -> Result<BTreeMap<u64, Vec<PathBuf>>> {
    let mut out: BTreeMap<u64, Vec<PathBuf>> = BTreeMap::new();
    let dir = store.join(layout::records_prefix(vault));
    for e in fs::read_dir(dir)? {
        let path = e?.path();
        let b = fs::read(&path)?;
        let frame = record::parse(&b)?;
        if frame.record_type == RecordType::Revision {
            let rev = Revision::decode(frame.body)?;
            out.entry(rev.number).or_default().push(path);
        }
    }
    Ok(out)
}

fn history_damage_cases(out: &Path, base: &Base, cases: &mut Vec<Value>) -> Result<()> {
    let vault = reopen(&base.dir.join("store"), &base.state_json)?
        .state
        .vault();
    let numbers: Vec<u64> = fs::read_to_string(base.dir.join("head.txt"))?
        .lines()
        .map(|l| l.parse())
        .collect::<std::result::Result<_, _>>()?;
    let (head, rename_revision) = (numbers[0], numbers[1]);
    let args = |name: &str| -> Vec<String> {
        vec![
            "--key-file".into(),
            format!("archives/{name}/vault.kit"),
            "--source".into(),
            format!("archives/{name}/store"),
        ]
    };
    let push = |cases: &mut Vec<Value>,
                name: &str,
                cmd: &str,
                extra: Vec<String>,
                exit: i32,
                desc: &str| {
        let mut a = args(name);
        a.extend(extra);
        let mut c = json!({ "name": name, "command": cmd, "args": a, "expect": { "exit": exit } });
        c["description"] = json!(desc);
        cases.push(c);
    };

    // A missing revision in the middle of the history.
    let dir = copy_case(out, base, "history-missing-revision")?;
    let revs = revision_files(&dir.join("store"), &vault)?;
    fs::remove_file(&revs[&(head - 3)][0])?;
    push(
        cases,
        "history-missing-revision",
        "inspect",
        vec![],
        21,
        "One revision in the middle of the history is deleted.",
    );

    // A replayed old head: the last revisions are gone, and a saved
    // checkpoint shows the newer head.
    let dir = copy_case(out, base, "history-replayed-old-head")?;
    let revs = revision_files(&dir.join("store"), &vault)?;
    fs::remove_file(&revs[&head][0])?;
    fs::remove_file(&revs[&(head - 1)][0])?;
    fs::copy(
        base.dir.join("head.checkpoint"),
        dir.join("head.checkpoint"),
    )?;
    push(
        cases,
        "history-replayed-old-head",
        "inspect",
        vec![
            "--checkpoint".into(),
            "archives/history-replayed-old-head/head.checkpoint".into(),
        ],
        21,
        "The storage shows an older head; a saved checkpoint shows the newer one.",
    );
    push(
        cases,
        "history-old-head-without-checkpoint",
        "inspect",
        vec![],
        0,
        "Without a checkpoint, the same older head is only the latest visible verified revision, never current.",
    );
    if let Some(c) = cases.last_mut() {
        c["args"] = json!([
            "--key-file",
            "archives/history-replayed-old-head/vault.kit",
            "--source",
            "archives/history-replayed-old-head/store"
        ]);
        c["expect"]["stdoutContains"] = json!("freshness unverified");
    }

    // A lagging replica next to a complete root.
    push(cases, "history-lagging-replica", "inspect", vec!["--source".into(), "archives/history/store".into()], 0, "One root lags; the reader reports the highest verified head across roots and names the lagging root.");
    if let Some(c) = cases.last_mut() {
        c["args"] = json!([
            "--key-file",
            "archives/history/vault.kit",
            "--source",
            "archives/history-replayed-old-head/store",
            "--source",
            "archives/history/store"
        ]);
        c["expect"]["stdoutContains"] = json!("lags by 2 revisions");
    }

    // A fork: a second valid revision on the predecessor of the head.
    let dir = copy_case(out, base, "history-fork")?;
    let store = dir.join("store");
    let s = reopen(&store, &base.state_json)?;
    let pred = s
        .history
        .chain
        .iter()
        .map(|&i| &s.history.nodes[i])
        .find(|n| n.number == head - 1)
        .ok_or("pred")?
        .digest;
    let docs = s.catalog.lookup("/Documents").ok_or("docs")?;
    let mut op = Operation::new(OpKind::CreateFolder, Id::random());
    op.parent_id = Some(docs);
    op.name = Some(b"forked".to_vec());
    let fork = s.sign_revision(
        head - 1,
        pred,
        vec![op],
        &[],
        None,
        &s.keys.device,
        s.state.device(),
    );
    let fork_digest = Digest::of(&fork);
    s.store.put(&layout::new_record_key(&vault), &fork)?;
    push(
        cases,
        "history-fork",
        "restore",
        vec!["--output".into(), "{output}".into()],
        23,
        "Two valid revisions share one predecessor; the reader stops and reports both.",
    );
    let original = s.history.head().ok_or("head")?.digest;
    push(
        cases,
        "history-fork-selected",
        "restore",
        vec![
            "--output".into(),
            "{output}".into(),
            "--branch".into(),
            original.hex()[..16].to_string(),
            "--current-only".into(),
        ],
        0,
        "The owner names the branch to follow.",
    );
    if let Some(c) = cases.last_mut() {
        c["args"] = json!([
            "--key-file",
            "archives/history-fork/vault.kit",
            "--source",
            "archives/history-fork/store",
            "--output",
            "{output}",
            "--branch",
            &original.hex()[..16],
            "--current-only"
        ]);
    }

    // A fork resolved by a continuation on the kept branch.
    let dir = copy_case(out, base, "history-fork-continued")?;
    let store = dir.join("store");
    let s = reopen(&store, &base.state_json)?;
    s.store.put(&layout::new_record_key(&vault), &fork)?;
    let cont = s.sign_revision(
        head,
        original,
        vec![],
        &[],
        Some(Continuation {
            abandoned_number: head,
            abandoned_digest: fork_digest,
        }),
        &s.keys.device,
        s.state.device(),
    );
    s.store.put(&layout::new_record_key(&vault), &cont)?;
    push(
        cases,
        "history-fork-continued",
        "inspect",
        vec![],
        0,
        "A signed continuation on one branch names the other branch head as abandoned.",
    );
    if let Some(c) = cases.last_mut() {
        c["expect"]["stdoutContains"] = json!("abandoned by a continuation");
    }

    // A continuation signed by a device that may contribute but does not
    // hold manage: only an owner device resolves a fork, so the revision is
    // invalid and the fork stays.
    let dir = copy_case(out, base, "history-fork-continued-by-contributor")?;
    let s = reopen(&dir.join("store"), &base.state_json)?;
    s.store.put(&layout::new_record_key(&vault), &fork)?;
    let contributor = SigningKey::generate();
    let contributor_id = Id::random();
    let grant = Grant {
        vault_id: vault,
        grant_id: Id::random(),
        device_id: contributor_id,
        device_signing_key: contributor.public(),
        device_unwrap_recipient: drive_archive::crypto::Identity::generate()
            .recipient()
            .text(),
        scope_id: s.state.scope(),
        capabilities: caps::CONTRIBUTE,
        access_epoch: 1,
        expiry_revision: 0,
        expiry_time: 0,
        label: Vec::new(),
    };
    let mut granting = Revision::decode(
        record::parse(&s.sign_revision(
            head,
            original,
            vec![],
            &[],
            None,
            &s.keys.device,
            s.state.device(),
        ))?
        .body,
    )?;
    granting.authority = vec![SignedAuthority::sign(
        AuthorityChange::Grant(grant),
        s.keys.owner.as_ref().expect("an owner device"),
    )];
    let granting = granting.seal(&s.keys.device);
    s.store.put(&layout::new_record_key(&vault), &granting)?;
    let cont = s.sign_revision(
        head + 1,
        Digest::of(&granting),
        vec![],
        &[],
        Some(Continuation {
            abandoned_number: head,
            abandoned_digest: fork_digest,
        }),
        &contributor,
        contributor_id,
    );
    s.store.put(&layout::new_record_key(&vault), &cont)?;
    push(
        cases,
        "history-fork-continued-by-contributor",
        "restore",
        vec!["--output".into(), "{output}".into()],
        21,
        "A continuation signed by a device with a contribute grant but without manage is an invalid revision: the fork stays (23) and the revision above the head is a gap (21), which takes precedence.",
    );
    if let Some(c) = cases.last_mut() {
        c["expect"]["stdoutContains"] = json!("conflicting histories");
    }

    // A tampered signed name: one byte of an encrypted revision body.
    let dir = copy_case(out, base, "history-tampered-name")?;
    let revs = revision_files(&dir.join("store"), &vault)?;
    let path = &revs[&rename_revision][0];
    let mut b = fs::read(path)?;
    let at = b.len() - 1 - 96 - 40;
    b[at] ^= 0x20;
    fs::write(path, b)?;
    push(
        cases,
        "history-tampered-name",
        "inspect",
        vec![],
        21,
        "One byte inside the encrypted body of a revision is changed; its signature fails.",
    );

    // A revision signed by a device without a grant.
    let dir = copy_case(out, base, "history-unauthorized-signer")?;
    let s = reopen(&dir.join("store"), &base.state_json)?;
    let intruder = SigningKey::generate();
    let bad = s.sign_revision(head, original, vec![], &[], None, &intruder, Id::random());
    s.store.put(&layout::new_record_key(&vault), &bad)?;
    push(
        cases,
        "history-unauthorized-signer",
        "inspect",
        vec![],
        21,
        "A revision on the head is signed by a device that no owner granted.",
    );

    // A forged grant: an authority change not signed by the owner key.
    let dir = copy_case(out, base, "history-forged-grant")?;
    let s = reopen(&dir.join("store"), &base.state_json)?;
    let forger = SigningKey::generate();
    let device = SigningKey::generate();
    let grant = Grant {
        vault_id: vault,
        grant_id: Id::random(),
        device_id: Id::random(),
        device_signing_key: device.public(),
        device_unwrap_recipient: drive_archive::crypto::Identity::generate()
            .recipient()
            .text(),
        scope_id: s.state.scope(),
        capabilities: caps::ALL,
        access_epoch: 1,
        expiry_revision: 0,
        expiry_time: 0,
        label: Vec::new(),
    };
    let mut rev = Revision::decode(
        record::parse(&s.sign_revision(
            head,
            original,
            vec![],
            &[],
            None,
            &s.keys.device,
            s.state.device(),
        ))?
        .body,
    )?;
    rev.authority = vec![SignedAuthority::sign(
        AuthorityChange::Grant(grant),
        &forger,
    )];
    let bytes = rev.seal(&s.keys.device);
    s.store.put(&layout::new_record_key(&vault), &bytes)?;
    push(
        cases,
        "history-forged-grant",
        "inspect",
        vec![],
        21,
        "A revision carries a grant that is signed by a key other than the owner key.",
    );

    // A record of a newer format version.
    let dir = copy_case(out, base, "format-unsupported-version")?;
    let mut future = record::unsigned(RecordType::Revision, b"");
    future[8] = 0;
    future[9] = 2;
    fs::write(
        dir.join("store")
            .join(layout::records_prefix(&vault))
            .join("ffffffffffffffffffffffffffffffff"),
        future,
    )?;
    push(
        cases,
        "format-unsupported-version",
        "inspect",
        vec![],
        12,
        "The records area holds a record of archive format version 2.",
    );
    if let Some(c) = cases.last_mut() {
        c["expect"]["stdoutContains"] = json!("version 2");
    }
    Ok(())
}

/// Snapshots (format section 17): one at the head of a history with purges
/// and a placement policy, one at an older revision, an owner-signed one
/// whose image differs from the replay, and one of a device without manage.
fn snapshot_cases(out: &Path, base: &Base, cases: &mut Vec<Value>) -> Result<()> {
    let push = |cases: &mut Vec<Value>, name: &str, dir: &str, contains: &str, desc: &str| {
        let mut c = case(
            name,
            "inspect",
            vec![
                "--key-file",
                &format!("archives/{dir}/vault.kit"),
                "--source",
                &format!("archives/{dir}/store"),
            ],
            0,
        );
        c["description"] = json!(desc);
        c["expect"]["stdoutContains"] = json!(contains);
        cases.push(c);
    };
    let catalog_at = |s: &Session, n: u64| -> Result<drive_archive::catalog::Catalog> {
        let keyring = drive_archive::catalog::KeyRing {
            recovery: Vec::new(),
            scope_access: vec![(s.state.scope(), 1, s.keys.scope_access.clone_identity())],
        };
        let (c, stop) = s.archive.catalog(&s.history, &keyring, Some(n));
        if let Some(stop) = stop {
            return Err(stop.error.message.into());
        }
        Ok(c)
    };

    // A history that also purges a version, purges a folder with its
    // contents and sets a placement policy, then two snapshots.
    let dir = copy_case(out, base, "snapshot")?;
    let mut s = reopen(&dir.join("store"), &base.state_json)?;
    let vault = s.state.vault();
    let root = s.state.root();
    let older = s.head().0 - 2;
    let doomed = folder(&mut s, root, b"Doomed")?;
    let inner = folder(&mut s, doomed, b"Inner")?;
    create_file(
        &mut s,
        inner,
        b"gone.txt",
        b"purged with its folder\n",
        1_700_000_900,
    )?;
    let mut purge = Operation::new(OpKind::Purge, doomed);
    purge.flags = 0;
    s.commit(vec![purge], &[])?;
    let notes = s.resolve("/Documents/notes.md")?;
    let second = s.catalog.nodes[&notes].versions[1].version_id;
    let mut purge_version = Operation::new(OpKind::Purge, notes);
    purge_version.version_id = Some(second);
    s.commit(vec![purge_version], &[])?;
    let small = s.resolve("/Documents/small.txt")?;
    let current = s.catalog.nodes[&small]
        .current_version()
        .unwrap()
        .version_id;
    let mut purge_current = Operation::new(OpKind::Purge, small);
    purge_current.version_id = Some(current);
    s.commit(vec![purge_current], &[])?;
    let photos = s.resolve("/Photos")?;
    let mut place = Operation::new(OpKind::SetPlacement, photos);
    place.placement = Some(b"opaque routing policy".to_vec());
    s.commit(vec![place], &[])?;
    let head = s.head().0;
    let at_head = s.snapshot()?;
    s.store.put(&layout::new_record_key(&vault), &at_head)?;
    let old = s.snapshot_of(older, &catalog_at(&s, older)?)?;
    s.store.put(&layout::new_record_key(&vault), &old)?;
    let at_head_line = format!("snapshot of revision {head} matches the replay");
    let old_line = format!("snapshot of revision {older} matches the replay");
    push(
        cases,
        "snapshot-head",
        "snapshot",
        &at_head_line,
        "A snapshot of the head, after purges of a folder with its contents, of a retained version and of a current version, and a placement policy, matches the replay.",
    );
    push(
        cases,
        "snapshot-older",
        "snapshot",
        &old_line,
        "A snapshot of an older revision, beside one of the head, matches the replay up to its revision.",
    );

    // An owner-signed snapshot whose image is not the replay: a name of
    // the older catalog under the head's revision.
    let dir = copy_case(out, base, "snapshot-differs")?;
    let s = reopen(&dir.join("store"), &base.state_json)?;
    let head = s.head().0;
    let mut wrong = catalog_at(&s, head)?;
    let docs = s.resolve("/Documents")?;
    let renamed = wrong.nodes.get_mut(&docs).unwrap();
    std::sync::Arc::make_mut(renamed).name = b"Documentz".to_vec();
    let bytes = s.snapshot_of(head, &wrong)?;
    s.store
        .put(&layout::new_record_key(&vault_of(&s)), &bytes)?;
    let line = format!("snapshot of revision {head} does not match the replay");
    push(
        cases,
        "snapshot-differs",
        "snapshot-differs",
        &line,
        "An owner device signed a snapshot whose image renames a folder; it is reported and ignored.",
    );

    // A snapshot signed by a device that holds no manage grant.
    let dir = copy_case(out, base, "snapshot-forged")?;
    let s = reopen(&dir.join("store"), &base.state_json)?;
    let head = s.head().0;
    let genuine = drive_archive::model::Snapshot::open(&s.snapshot()?)?.snapshot;
    let forger = SigningKey::generate();
    let forged = drive_archive::model::Snapshot {
        signer_device: Id::random(),
        ..genuine
    }
    .seal(&forger);
    s.store
        .put(&layout::new_record_key(&vault_of(&s)), &forged)?;
    let line = format!("snapshot of revision {head} does not verify");
    push(
        cases,
        "snapshot-forged",
        "snapshot-forged",
        &line,
        "A snapshot is signed by a device without a manage grant; it is reported and ignored.",
    );
    Ok(())
}

fn vault_of(s: &Session) -> Id {
    s.state.vault()
}

/// Two access epochs, then a second recovery key that supplementary
/// envelopes (record type 7) carry back over the history, then a third
/// epoch without the first recovery key.
fn keys_cases(out: &Path, cases: &mut Vec<Value>) -> Result<()> {
    let dir = out.join("archives/keys");
    fs::create_dir_all(&dir)?;
    let store = dir.join("store");
    let created = create_vault(&store, "keys writer")?;
    write_kit(&dir, &created.kit)?;
    let mut s = session(&store, created.state)?;
    let root = s.state.root();
    let mut files = BTreeMap::new();
    let mut add = |s: &mut Session, name: &str| -> Result<()> {
        let data = format!("content of {name}\n").into_bytes();
        create_file(s, root, name.as_bytes(), &data, 1_700_000_000)?;
        files.insert(name.to_string(), json!(b3(&data)));
        Ok(())
    };
    // The removal of a device starts the second epoch.
    let device = Id::random();
    let grant = Grant {
        vault_id: s.state.vault(),
        grant_id: Id::random(),
        device_id: device,
        device_signing_key: SigningKey::generate().public(),
        device_unwrap_recipient: drive_archive::crypto::Identity::generate()
            .recipient()
            .text(),
        scope_id: s.state.scope(),
        capabilities: caps::READ,
        access_epoch: 1,
        expiry_revision: 0,
        expiry_time: 0,
        label: Vec::new(),
    };
    s.commit_authority(vec![AuthorityChange::Grant(grant)])?;
    add(&mut s, "epoch 1.txt")?;
    s.revoke_device(device)?;
    add(&mut s, "epoch 2.txt")?;
    let kit = s.begin_recovery_change(Vec::new())?;
    fs::write(dir.join("new.kit"), kit.render(None, None))?;
    s.test_recovery_kit(&kit)?;
    while s.continue_recovery_change(100)?.outstanding > 0 {}
    s.finish_recovery_change(None)?;
    add(&mut s, "epoch 3.txt")?;

    let args = |kit: &'static str| {
        vec![
            "--key-file",
            kit,
            "--source",
            "archives/keys/store",
            "--output",
            "{output}",
        ]
    };
    let mut c = case("keys-new-kit", "restore", args("archives/keys/new.kit"), 0);
    let mut old = case(
        "keys-retired-kit",
        "restore",
        args("archives/keys/vault.kit"),
        10,
    );
    old["description"] = json!("The kit of a retired recovery key does not open the epoch that started without it, and the reader says so.");
    c["description"] = json!("Three access epochs. The kit of the second recovery key opens the versions and catalog keys from before it through supplementary envelopes.");
    c["expect"]["files"] = json!(files);
    cases.push(c);
    cases.push(old);
    Ok(())
}

fn names_cases(out: &Path, cases: &mut Vec<Value>) -> Result<()> {
    let dir = out.join("archives/names");
    fs::create_dir_all(&dir)?;
    let store = dir.join("store");
    let created = create_vault(&store, "names writer")?;
    write_kit(&dir, &created.kit)?;
    let mut s = session(&store, created.state)?;
    let root = s.state.root();
    let folder_id = folder(&mut s, root, b"names")?;
    let names: Vec<&str> = vec![
        "file.txt",
        "FILE.txt",
        "caf\u{e9}",
        "cafe\u{301}",
        "Test\u{ff1a}1.jpg",
        "Test:1.jpg",
        "aux.c",
        "NUL.tar.gz",
        "COM\u{b9}",
        "ends with a period.",
        "a:b",
        "\u{131}stanbul",
        "istanbul",
        "\u{130}stanbul",
        "Istanbul",
    ];
    // One revision, as one upload from a source folder that holds all.
    let mut ops = Vec::new();
    let mut staged = Vec::new();
    let mut by_name = BTreeMap::new();
    for (i, name) in names.iter().enumerate() {
        let data = format!("content {i}: {name}\n").into_bytes();
        let v = s.stage_bytes(&data, 1_700_000_000 * 1_000_000_000, name)?;
        let mut op = Operation::new(OpKind::CreateFile, Id::random());
        op.parent_id = Some(folder_id);
        op.name = Some(name.as_bytes().to_vec());
        op.version_id = Some(v.version_id);
        op.manifest_digest = Some(v.manifest_digest);
        ops.push(op);
        staged.push(v);
        by_name.insert(name.to_string(), b3(&data));
    }
    s.commit(ops, &staged)?;

    // With Windows rules forced, the written names are fixed by the rules
    // and by the order of the stored name bytes.
    let windows: BTreeMap<&str, &str> = BTreeMap::from([
        ("FILE.txt", "FILE.txt"),
        ("file.txt", "file ~1.txt"),
        ("Test:1.jpg", "Test_1.jpg"),
        ("Test\u{ff1a}1.jpg", "Test\u{ff1a}1.jpg"),
        ("aux.c", "aux_.c"),
        ("NUL.tar.gz", "NUL_.tar.gz"),
        ("COM\u{b9}", "COM\u{b9}_"),
        ("ends with a period.", "ends with a period_"),
        ("a:b", "a_b"),
        ("cafe\u{301}", "cafe\u{301}"),
        ("caf\u{e9}", "caf\u{e9} ~1"),
        ("Istanbul", "Istanbul"),
        ("istanbul", "istanbul ~1"),
        ("\u{130}stanbul", "\u{130}stanbul"),
        ("\u{131}stanbul", "\u{131}stanbul"),
    ]);
    let mut files = BTreeMap::new();
    for (orig, written) in &windows {
        files.insert(format!("names/{written}"), json!(by_name[*orig]));
    }
    files.insert("restore-name-map.json".into(), Value::Null);
    let mut c = case(
        "names-windows-rules",
        "restore",
        vec![
            "--key-file",
            "archives/names/vault.kit",
            "--source",
            "archives/names/store",
            "--output",
            "{output}",
            "--windows-names",
        ],
        0,
    );
    c["description"] = json!("The name fixtures of the vault name rules, restored with Windows rules forced. The name map records every mapped name.");
    c["expect"]["files"] = json!(files);
    let mapped: Vec<Value> = windows
        .iter()
        .filter(|(o, w)| o != w)
        .map(|(o, w)| json!({ "writtenPath": format!("names/{w}"), "originalName": o }))
        .collect();
    c["expect"]["nameMap"] = json!(mapped);
    cases.push(c);
    let mut c = case(
        "names-list",
        "list",
        vec![
            "--key-file",
            "archives/names/vault.kit",
            "--source",
            "archives/names/store",
        ],
        0,
    );
    c["expect"]["stdoutContains"] = json!("Test\u{ff1a}1.jpg");
    cases.push(c);
    Ok(())
}

fn hostile_cases(out: &Path, cases: &mut Vec<Value>) -> Result<()> {
    let dir = out.join("archives/hostile");
    fs::create_dir_all(&dir)?;
    let store = dir.join("store");
    let created = create_vault(&store, "hostile writer")?;
    write_kit(&dir, &created.kit)?;
    let mut s = session(&store, created.state)?;
    let root = s.state.root();
    let docs = folder(&mut s, root, b"Docs")?;
    let safe = folder(&mut s, root, b"Safe")?;
    let mut ops = Vec::new();
    let mut staged = Vec::new();
    let hostile: Vec<&[u8]> = vec![
        b"../escape.txt",
        b"/etc/passwd",
        b"..",
        b".",
        b"a/b",
        b"",
        b"nul\0byte",
        &[0xff, 0xfe],
    ];
    for (i, name) in hostile.iter().enumerate() {
        let v = s.stage_bytes(format!("hostile {i}\n").as_bytes(), 0, "")?;
        let mut op = Operation::new(OpKind::CreateFile, Id::random());
        op.parent_id = Some(root);
        op.name = Some(name.to_vec());
        op.version_id = Some(v.version_id);
        op.manifest_digest = Some(v.manifest_digest);
        ops.push(op);
        staged.push(v);
    }
    // A file in a folder that the output replaces with a link.
    let link_data = b"written through a link?\n".to_vec();
    let v = s.stage_bytes(&link_data, 0, "")?;
    let mut op = Operation::new(OpKind::CreateFile, Id::random());
    op.parent_id = Some(docs);
    op.name = Some(b"inside.txt".to_vec());
    op.version_id = Some(v.version_id);
    op.manifest_digest = Some(v.manifest_digest);
    ops.push(op);
    staged.push(v);
    let safe_data = b"a safe file\n".to_vec();
    let v = s.stage_bytes(&safe_data, 0, "")?;
    let mut op = Operation::new(OpKind::CreateFile, Id::random());
    op.parent_id = Some(safe);
    op.name = Some(b"ok.txt".to_vec());
    op.version_id = Some(v.version_id);
    op.manifest_digest = Some(v.manifest_digest);
    ops.push(op);
    staged.push(v);
    s.commit(ops, &staged)?;

    let mut c = case(
        "hostile-paths",
        "restore",
        vec![
            "--key-file",
            "archives/hostile/vault.kit",
            "--source",
            "archives/hostile/store",
            "--output",
            "{output}",
        ],
        30,
    );
    c["description"] = json!("An authorized writer stored names with traversal, absolute forms, slashes, NUL and invalid UTF-8, and the output holds a link where the folder Docs goes. Nothing is written outside the output; the safe file is restored.");
    c["setup"] = json!([{ "symlink": "Docs", "target": "{outside}" }]);
    c["expect"]["files"] = json!({ "Safe/ok.txt": b3(&safe_data) });
    c["expect"]["outsideEmpty"] = json!(true);
    cases.push(c);
    Ok(())
}

fn kit_cases(out: &Path, base: &Base, cases: &mut Vec<Value>) -> Result<()> {
    // Another vault's kit for the history archive.
    let dir = out.join("archives/kit-other-vault");
    fs::create_dir_all(&dir)?;
    let other = create_vault(&dir.join("unused-store"), "other")?;
    write_kit(&dir, &other.kit)?;
    fs::remove_dir_all(dir.join("unused-store"))?;
    let mut c = case(
        "kit-other-vault",
        "inspect",
        vec![
            "--key-file",
            "archives/kit-other-vault/vault.kit",
            "--source",
            "archives/history/store",
        ],
        10,
    );
    c["description"] = json!("The kit belongs to another vault.");
    cases.push(c);

    // A mistyped kit.
    let text = fs::read_to_string(base.dir.join("vault.kit"))?;
    let at =
        text.find(drive_archive::kit::BEGIN).ok_or("kit")? + drive_archive::kit::BEGIN.len() + 20;
    let mut b = text.into_bytes();
    b[at] = if b[at] == b'Q' { b'R' } else { b'Q' };
    fs::create_dir_all(out.join("archives/kit-mistyped"))?;
    fs::write(out.join("archives/kit-mistyped/vault.kit"), b)?;
    let mut c = case(
        "kit-mistyped",
        "inspect",
        vec![
            "--key-file",
            "archives/kit-mistyped/vault.kit",
            "--source",
            "archives/history/store",
        ],
        10,
    );
    c["description"] = json!(
        "One character of the key block is mistyped; the checksum fails with a clear message."
    );
    c["expect"]["stdoutContains"] = json!("damaged or mistyped");
    cases.push(c);

    // A kit protected with a passphrase.
    let s = reopen(&base.dir.join("store"), &base.state_json)?;
    let _ = s;
    let kit_text = fs::read_to_string(base.dir.join("vault.kit"))?;
    let kit = match drive_archive::kit::Kit::parse(&kit_text)? {
        drive_archive::kit::KitFile::Open(k) => k,
        _ => return Err("kit".into()),
    };
    let dir = out.join("archives/kit-passphrase");
    fs::create_dir_all(&dir)?;
    fs::write(
        dir.join("vault.kit"),
        kit.render(
            Some(age::secrecy::SecretString::from(
                "correct horse battery".to_string(),
            )),
            Some(10),
        ),
    )?;
    fs::write(dir.join("passphrase.txt"), "correct horse battery\n")?;
    fs::write(dir.join("wrong-passphrase.txt"), "wrong\n")?;
    cases.push(case(
        "kit-passphrase",
        "inspect",
        vec![
            "--key-file",
            "archives/kit-passphrase/vault.kit",
            "--passphrase-file",
            "archives/kit-passphrase/passphrase.txt",
            "--source",
            "archives/history/store",
        ],
        0,
    ));
    cases.push(case(
        "kit-wrong-passphrase",
        "inspect",
        vec![
            "--key-file",
            "archives/kit-passphrase/vault.kit",
            "--passphrase-file",
            "archives/kit-passphrase/wrong-passphrase.txt",
            "--source",
            "archives/history/store",
        ],
        10,
    ));
    Ok(())
}

/// Known-answer vectors for the encoding and the signatures, with fixed
/// keys, so that an independent reader can check its decoder byte for
/// byte.
fn known_answers(out: &Path) -> Result<()> {
    let dir = out.join("kat");
    fs::create_dir_all(&dir)?;
    let owner = SigningKey::from_seed(&[7u8; 32]);
    let boot = Bootstrap {
        vault_id: Id([0x11; 16]),
        trust_anchor: owner.public(),
        recovery_recipient: "age1zvkyg2lqzraa2lnjvqej32nkuu0ues2s82hzrye869xeexvn73equnujwj".into(),
        recovery_epoch: 1,
        archive_format: 1,
        first_revision_id: Id([0x22; 16]),
        name_key_version: drive_archive::names::NAME_KEY_VERSION.into(),
        created_at: 1_766_275_200,
    };
    let bytes = boot.seal(&owner);
    fs::write(dir.join("bootstrap.rec"), &bytes)?;
    let mut e = encoding::Encoder::new();
    e.u64(1, 1)
        .text(2, "a")
        .list(3, [b"x".as_slice(), b"yz".as_slice()]);
    let fields = e.finish();
    let doc = json!({
        "note": "Ed25519 signatures are deterministic, so these bytes are exact.",
        "ownerSeedHex": hex::encode([7u8; 32]),
        "ownerPublicHex": hex::encode(owner.public()),
        "bootstrap": {
            "file": "bootstrap.rec",
            "vaultIdHex": boot.vault_id.hex(),
            "recoveryRecipient": boot.recovery_recipient,
            "recoveryEpoch": 1,
            "archiveFormat": 1,
            "firstRevisionIdHex": boot.first_revision_id.hex(),
            "nameKeyVersion": boot.name_key_version,
            "createdAt": boot.created_at,
            "digestHex": b3(&bytes),
            "hex": hex::encode(&bytes),
        },
        "fields": {
            "description": "u64 tag 1 = 1, text tag 2 = \"a\", list tag 3 = [\"x\", \"yz\"], all critical",
            "hex": hex::encode(&fields),
        },
        "signatureContext": { "bootstrap": hex::encode(RecordType::Bootstrap.context()) },
    });
    fs::write(dir.join("vectors.json"), serde_json::to_vec_pretty(&doc)?)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Cases that came after the first fixtures. They need nothing of the first
// run but its archives, so that `--add` can make them.

/// The cases under construction.
struct Later<'a> {
    out: &'a Path,
    cases: &'a mut Vec<Value>,
}

impl Later<'_> {
    fn lacks(&self, name: &str) -> bool {
        !self.cases.iter().any(|c| c["name"] == name)
    }

    /// Adds a case that runs `command` with the kit and the stores of the
    /// named archives, given as paths below `archives`.
    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        name: &str,
        command: &str,
        kit: &str,
        stores: &[&str],
        extra: &[&str],
        exit: i32,
        description: &str,
    ) -> &mut Value {
        let mut args = vec!["--key-file".to_string(), format!("archives/{kit}")];
        for s in stores {
            args.extend(["--source".to_string(), format!("archives/{s}")]);
        }
        if command == "restore" {
            args.extend(["--output".to_string(), "{output}".to_string()]);
        }
        args.extend(extra.iter().map(|a| a.to_string()));
        self.cases.push(json!({
            "name": name, "command": command, "args": args,
            "description": description, "expect": { "exit": exit },
        }));
        self.cases.last_mut().expect("pushed")
    }

    /// A vault of its own below `archives/<name>`.
    fn vault(&self, name: &str) -> Result<(PathBuf, Session)> {
        let dir = self.out.join("archives").join(name);
        fs::create_dir_all(&dir)?;
        let store = dir.join("store");
        let created = create_vault(&store, "fixture writer")?;
        write_kit(&dir, &created.kit)?;
        Ok((dir, session(&store, created.state)?))
    }

    /// The bootstrap and the records of the history archive, without its
    /// objects: enough for `inspect`.
    fn history_records(&self, name: &str) -> Result<(PathBuf, Id)> {
        let from = self.out.join("archives/history/store/archive");
        let to = self.out.join("archives").join(name).join("store/archive");
        copy_dir(&from.join("bootstrap"), &to.join("bootstrap"))?;
        copy_dir(&from.join("records"), &to.join("records"))?;
        let vault = fs::read_dir(from.join("bootstrap"))?
            .next()
            .ok_or("no vault")??
            .file_name();
        let vault = Id::parse_hex(vault.to_str().ok_or("vault")?)?;
        Ok((self.out.join("archives").join(name), vault))
    }
}

fn history_kit(out: &Path) -> Result<drive_archive::kit::Kit> {
    let text = fs::read_to_string(out.join("archives/history/vault.kit"))?;
    match drive_archive::kit::Kit::parse(&text)? {
        drive_archive::kit::KitFile::Open(k) => Ok(k),
        _ => Err("kit".into()),
    }
}

fn op(kind: OpKind, node: Id, parent: Option<Id>) -> Operation {
    let mut op = Operation::new(kind, node);
    op.parent_id = parent;
    op
}

/// Puts a signed revision with operations that this writer would refuse on
/// the head, as a faulty client could.
fn commit_unchecked(s: &Session, ops: Vec<Operation>, staged: &[StagedVersion]) -> Result<()> {
    let head = s.history.head().ok_or("head")?;
    let bytes = s.sign_revision(
        head.number,
        head.digest,
        ops,
        staged,
        None,
        &s.keys.device,
        s.state.device(),
    );
    s.store
        .put(&layout::new_record_key(&s.state.vault()), &bytes)?;
    Ok(())
}

fn expect_files(case: &mut Value, files: &[(&str, &[u8])]) {
    let map: BTreeMap<&str, String> = files.iter().map(|(p, d)| (*p, b3(d))).collect();
    case["expect"]["files"] = json!(map);
}

fn later_cases(out: &Path, cases: &mut Vec<Value>) -> Result<()> {
    let mut l = Later { out, cases };
    damaged_record_cases(&mut l)?;
    bootstrap_cases(&mut l)?;
    checkpoint_cases(&mut l)?;
    tree_cases(&mut l)?;
    selection_cases(&mut l)?;
    version_cases(&mut l)?;
    name_cases(&mut l)?;
    snapshot_start_cases(&mut l)?;
    same_outcome_cases(&mut l)?;
    authority_cases(&mut l)?;
    body_cases(&mut l)?;
    honest_cases(&mut l)?;
    epoch_snapshot_cases(&mut l)?;
    storage_root_cases(&mut l)?;
    trash_cases(&mut l)?;
    rotation_cases(&mut l)?;
    operation_cases(&mut l)?;
    Ok(())
}

/// A device whose keys the fixtures hold, with a grant.
struct Peer {
    id: Id,
    key: SigningKey,
}

/// A revision number and digest.
type At = (u64, Digest);

fn head_of(s: &Session) -> At {
    s.head()
}

fn granted(s: &Session, peer: &Peer, capabilities: u64) -> SignedAuthority {
    let grant = Grant {
        vault_id: s.state.vault(),
        grant_id: Id::random(),
        device_id: peer.id,
        device_signing_key: peer.key.public(),
        device_unwrap_recipient: Identity::generate().recipient().text(),
        scope_id: s.state.scope(),
        capabilities,
        access_epoch: s.state.access_epoch,
        expiry_revision: 0,
        expiry_time: 0,
        label: Vec::new(),
    };
    let owner = s.keys.owner.as_ref().expect("an owner device");
    SignedAuthority::sign(AuthorityChange::Grant(grant), owner)
}

/// Adds a device on the head.
fn enroll(s: &mut Session, capabilities: u64) -> Result<Peer> {
    let peer = Peer {
        id: Id::random(),
        key: SigningKey::generate(),
    };
    let change = granted(s, &peer, capabilities).change;
    s.commit_authority(vec![change])?;
    Ok(peer)
}

/// Puts a revision of any signer on `on`, changed by `edit` before it is
/// signed, as a hostile device could.
fn forge(s: &Session, on: At, by: &Peer, edit: impl FnOnce(&mut Revision)) -> Result<At> {
    let bytes = s.sign_revision(on.0, on.1, vec![], &[], None, &by.key, by.id);
    let mut revision = Revision::decode(record::parse(&bytes)?.body)?;
    edit(&mut revision);
    let bytes = revision.seal(&by.key);
    s.store
        .put(&layout::new_record_key(&s.state.vault()), &bytes)?;
    Ok((on.0 + 1, Digest::of(&bytes)))
}

fn abandon(end: At) -> Option<Continuation> {
    Some(Continuation {
        abandoned_number: end.0,
        abandoned_digest: end.1,
    })
}

fn add_file(s: &mut Session, name: &str) -> Result<()> {
    let root = s.state.root();
    create_file(s, root, name.as_bytes(), name.as_bytes(), 1_700_000_000)?;
    Ok(())
}

/// Who may give up a branch, start an access epoch or write catalog keys.
fn authority_cases(l: &mut Later) -> Result<()> {
    let restore = |l: &mut Later, name: &str, exit: i32, files: &[&str], text: &str| {
        let (kit, store) = (format!("{name}/vault.kit"), format!("{name}/store"));
        let c = l.push(name, "restore", &kit, &[&store], &[], exit, text);
        let files: Vec<(&str, &[u8])> = files.iter().map(|f| (*f, f.as_bytes())).collect();
        if exit != 23 {
            expect_files(c, &files);
        }
    };
    for (name, helper) in [
        ("continuation-by-removed-owner", false),
        ("continuation-by-device-of-removed-owner", true),
    ] {
        if !l.lacks(name) {
            continue;
        }
        let (_, mut s) = l.vault(name)?;
        add_file(&mut s, "before.txt")?;
        let thief = enroll(&mut s, caps::ALL)?;
        let mut on = head_of(&s);
        let added = Peer {
            id: Id::random(),
            key: SigningKey::generate(),
        };
        let grant = granted(&s, &added, caps::ALL);
        s.revoke_device(thief.id)?;
        add_file(&mut s, "after.txt")?;
        let end = head_of(&s);
        // The keys of the time before the removal.
        let old = &s.state.earlier_epochs[0];
        let catalog = Identity::parse(&old.catalog_key)?;
        let past = |r: &mut Revision| {
            r.access_epoch = 1;
            let body = drive_archive::model::RevisionBody::default().encode();
            r.body = drive_archive::crypto::seal(&body, &[&catalog.recipient()]);
        };
        if helper {
            on = forge(&s, on, &thief, |r| {
                past(r);
                r.authority = vec![grant];
            })?;
        }
        forge(&s, on, if helper { &added } else { &thief }, |r| {
            past(r);
            r.continuation = abandon(end);
        })?;
        restore(
            l,
            name,
            23,
            &[],
            if helper {
                "A removed owner device adds another one on the revision before its removal, and that one abandons the removal: it counts no more than the removed device."
            } else {
                "A removed owner device signs a continuation on the revision before its removal that abandons it. It abandons nothing, and the fork stays."
            },
        );
    }
    let name = "continuation-by-new-owner";
    if l.lacks(name) {
        let (_, mut s) = l.vault(name)?;
        add_file(&mut s, "kept.txt")?;
        let on = head_of(&s);
        let own = Peer {
            id: s.state.device(),
            key: SigningKey::from_seed(&s.keys.device.seed()),
        };
        let fork = forge(&s, on, &own, |_| {})?;
        // The owner writes on without having seen the fork.
        let peer = Peer {
            id: Id::random(),
            key: SigningKey::generate(),
        };
        let grant = granted(&s, &peer, caps::ALL);
        let at = forge(&s, on, &own, |r| r.authority = vec![grant])?;
        forge(&s, at, &peer, |r| r.continuation = abandon(fork))?;
        restore(l, name, 0, &["kept.txt"], "An owner device that joined after the fork, through one that both branches accept, abandons the other branch.");
    }
    type Edit = fn(&mut Revision, &Session) -> Result<()>;
    let hostile: [(&str, u64, Edit, &str); 3] = [
        (
            "epoch-by-contributor",
            caps::READ | caps::CONTRIBUTE,
            |r, _| {
                r.access_epoch += 1;
                Ok(())
            },
            "A device without manage starts an access epoch whose keys nobody has: the revision does not verify.",
        ),
        (
            "epoch-skipped",
            caps::ALL,
            |r, _| {
                r.access_epoch += 2;
                Ok(())
            },
            "An access epoch that is not the next one: the revision does not verify, also of an owner device.",
        ),
        (
            "catalog-key-by-contributor",
            caps::READ | caps::CONTRIBUTE,
            |r, s| {
                let to = Recipient::parse(&s.state.recovery_recipient)?;
                r.catalog_keys = vec![CatalogKeyEnvelope {
                    scope_id: r.scope_id,
                    access_epoch: r.access_epoch,
                    envelope: Envelope::wrap(&Identity::generate(), RecipientKind::Recovery, r.recovery_epoch, &to),
                }];
                Ok(())
            },
            "A device without manage writes a false catalog key for the recovery recipient: the revision does not verify.",
        ),
    ];
    for (name, held, edit, text) in hostile {
        if l.lacks(name) {
            let (_, mut s) = l.vault(name)?;
            add_file(&mut s, "good.txt")?;
            let peer = enroll(&mut s, held)?;
            let mut done = Ok(());
            forge(&s, head_of(&s), &peer, |r| done = edit(r, &s))?;
            done?;
            restore(l, name, 21, &["good.txt"], text);
        }
    }
    Ok(())
}

/// Revisions whose header verifies and whose body no reader can apply, and
/// recovery envelopes that hold a wrong key.
fn body_cases(l: &mut Later) -> Result<()> {
    for (name, repaired) in [
        ("body-forbidden-operation", false),
        ("body-forbidden-operation-repaired", true),
        ("body-does-not-open", false),
        ("body-does-not-open-repaired", true),
    ] {
        if !l.lacks(name) {
            continue;
        }
        let (dir, mut s) = l.vault(name)?;
        add_file(&mut s, "good.txt")?;
        let peer = enroll(&mut s, caps::READ | caps::CONTRIBUTE)?;
        let state = s.state.clone();
        let on = head_of(&s);
        let file = s.catalog.lookup("/good.txt").ok_or("file")?;
        let key = if name.starts_with("body-does-not-open") {
            Identity::generate().recipient()
        } else {
            s.keys.catalog.recipient()
        };
        let mut end = forge(&s, on, &peer, |r| {
            let body = drive_archive::model::RevisionBody {
                operations: vec![op(OpKind::Purge, file, None)],
                storage_roots: Vec::new(),
            };
            r.body = drive_archive::crypto::seal(&body.encode(), &[&key]);
        })?;
        let mut files = vec!["good.txt"];
        if repaired {
            // The same device went on behind it.
            for _ in 0..3 {
                end = forge(&s, end, &peer, |_| {})?;
            }
            let own = Peer {
                id: s.state.device(),
                key: SigningKey::from_seed(&s.keys.device.seed()),
            };
            forge(&s, on, &own, |r| r.continuation = abandon(end))?;
            let mut s = session(&dir.join("store"), state)?;
            s.revoke_device(peer.id)?;
            add_file(&mut s, "after.txt")?;
            files.push("after.txt");
        }
        let files: Vec<(&str, &[u8])> = files.iter().map(|f| (*f, f.as_bytes())).collect();
        let (kit, store) = (format!("{name}/vault.kit"), format!("{name}/store"));
        let (exit, text) = if repaired {
            (0, "An owner device abandoned the revision whose body no reader can apply, with everything after it, and removed the device that signed it.")
        } else {
            (21, "The header of the newest revision verifies and its body is invalid: the history ends before it.")
        };
        let c = l.push(name, "restore", &kit, &[&store], &[], exit, text);
        expect_files(c, &files);
        if repaired {
            let name = format!("{name}-inspect");
            let c = l.push(
                &name,
                "inspect",
                &kit,
                &[&store],
                &[],
                0,
                "The abandoned branch is listed.",
            );
            c["expect"]["stdoutContains"] = json!("abandoned by a continuation");
        }
    }
    let name = "keys-false-envelopes";
    if l.lacks(name) {
        let (dir, mut s) = l.vault(name)?;
        add_file(&mut s, "a.txt")?;
        let kit = s.begin_recovery_change(Vec::new())?;
        fs::write(dir.join("new.kit"), kit.render(None, None))?;
        s.test_recovery_kit(&kit)?;
        while s.continue_recovery_change(100)?.outstanding > 0 {}
        // Before and after the good ones, in the order of the record keys.
        let owners = s.archive.manifests.keys().chain(s.archive.revisions.keys());
        let to = kit.recovery_identity.recipient();
        for owner in owners {
            for at in [0u8, 255] {
                let record = KeyEnvelopeRecord {
                    vault_id: s.state.vault(),
                    owner_digest: *owner,
                    envelope: Envelope::wrap(
                        &Identity::generate(),
                        RecipientKind::Recovery,
                        kit.recovery_epoch,
                        &to,
                    ),
                    signer_device: s.state.device(),
                };
                let mut id = Id::random();
                id.0[0] = at;
                let key = format!("{}{}", layout::records_prefix(&s.state.vault()), id.hex());
                s.store.put(&key, &record.seal(&SigningKey::generate()))?;
            }
        }
        let c = l.push(
            name,
            "restore",
            "keys-false-envelopes/new.kit",
            &["keys-false-envelopes/store"],
            &[],
            0,
            "Recovery envelopes that hold a wrong key stand beside the good ones: a reader passes over them.",
        );
        expect_files(c, &[("a.txt", b"a.txt")]);
    }
    Ok(())
}

fn damaged_record_cases(l: &mut Later) -> Result<()> {
    let flip = |l: &Later, name: &str, at: fn(usize) -> usize| -> Result<()> {
        let (dir, vault) = l.history_records(name)?;
        let revs = revision_files(&dir.join("store"), &vault)?;
        let path = &revs.values().next_back().ok_or("no head")?[0];
        let mut b = fs::read(path)?;
        let at = at(b.len());
        b[at] ^= 1;
        fs::write(path, b)?;
        Ok(())
    };
    if l.lacks("damage-head-signature") {
        flip(l, "damage-head-signature", |len| len - 1)?;
        l.push(
            "damage-head-signature",
            "inspect",
            "history/vault.kit",
            &["damage-head-signature/store"],
            &[],
            21,
            "One bit of the signature of the newest revision is changed: a revision above the verified head is a gap.",
        );
    }
    if l.lacks("damage-head-frame") {
        flip(l, "damage-head-frame", |_| 0)?;
        l.push(
            "damage-head-frame",
            "inspect",
            "history/vault.kit",
            &["damage-head-frame/store"],
            &[],
            22,
            "The frame of the newest revision is broken, so nothing names its number: a damaged record is never passed over in silence.",
        );
        l.push(
            "damage-head-one-replica",
            "inspect",
            "history/vault.kit",
            &["damage-head-frame/store", "history/store"],
            &[],
            0,
            "The newest revision is damaged in one source and good in the other under the same key.",
        );
    }
    Ok(())
}

fn bootstrap_cases(l: &mut Later) -> Result<()> {
    if l.lacks("damage-bootstrap-one-replica") {
        let (dir, vault) = l.history_records("damage-bootstrap")?;
        let path = dir.join("store").join(layout::bootstrap_key(&vault));
        let mut b = fs::read(&path)?;
        b[40] ^= 1;
        fs::write(&path, b)?;
        let (bad, good) = ("damage-bootstrap/store", "history/store");
        for (name, stores) in [
            ("damage-bootstrap-one-replica", [bad, good]),
            ("damage-bootstrap-second-replica", [good, bad]),
        ] {
            l.push(
                name,
                "inspect",
                "history/vault.kit",
                &stores,
                &[],
                0,
                "The bootstrap is damaged in one of two sources; the good copy is used, in either order.",
            );
        }
        l.push(
            "damage-bootstrap",
            "inspect",
            "history/vault.kit",
            &[bad],
            &[],
            22,
            "The only copy of the bootstrap is damaged and the kit, an older one, holds none.",
        );
    }
    if l.lacks("kit-with-bootstrap") {
        let dir = l.out.join("archives/kit-with-bootstrap");
        copy_dir(&l.out.join("archives/history/store"), &dir.join("store"))?;
        let mut kit = history_kit(l.out)?;
        let path = dir.join("store").join(layout::bootstrap_key(&kit.vault_id));
        kit.bootstrap = Some(fs::read(&path)?);
        fs::remove_file(&path)?;
        write_kit(&dir, &kit)?;
        let files = l
            .cases
            .iter()
            .find(|c| c["name"] == "history-restore-all")
            .ok_or("history")?["expect"]["files"]
            .clone();
        l.push(
            "kit-with-bootstrap",
            "restore",
            "kit-with-bootstrap/vault.kit",
            &["kit-with-bootstrap/store"],
            &["--include-trash"],
            20,
            "The bootstrap object is lost. The copy in the kit stands in for it: every file restores, and the lost object is reported.",
        )["expect"]["files"] = files;
        l.push(
            "kit-with-bootstrap-wrong-source",
            "inspect",
            "kit-with-bootstrap/vault.kit",
            &["names/store"],
            &[],
            10,
            "A kit with a bootstrap does not hide that the source holds another vault.",
        );
    }
    let spoiled =
        |l: &mut Later, name: &str, desc: &str, change: fn(&mut Bootstrap)| -> Result<()> {
            if !l.lacks(name) {
                return Ok(());
            }
            let (dir, s) = l.vault(name)?;
            let path = dir
                .join("store")
                .join(layout::bootstrap_key(&s.state.vault()));
            let (mut boot, _) = Bootstrap::open(&fs::read(&path)?)?;
            change(&mut boot);
            fs::write(&path, boot.seal(s.keys.owner.as_ref().ok_or("owner")?))?;
            l.push(
                name,
                "inspect",
                &format!("{name}/vault.kit"),
                &[&format!("{name}/store")],
                &[],
                12,
                desc,
            );
            Ok(())
        };
    spoiled(
        l,
        "bootstrap-format-2",
        "The bootstrap names archive format 2.",
        |b| b.archive_format = 2,
    )?;
    spoiled(
        l,
        "bootstrap-name-key-unknown",
        "The bootstrap names a name key version that no reader knows.",
        |b| b.name_key_version = "nfc-simple-fold/unicode-99.0.0".into(),
    )
}

fn checkpoint_cases(l: &mut Later) -> Result<()> {
    if l.lacks("checkpoint-damaged") {
        let dir = l.out.join("archives/checkpoint-damaged");
        fs::create_dir_all(&dir)?;
        let mut b = fs::read(l.out.join("archives/history/head.checkpoint"))?;
        let last = b.len() - 1;
        b[last] ^= 1;
        fs::write(dir.join("head.checkpoint"), b)?;
        l.push(
            "checkpoint-damaged",
            "inspect",
            "history/vault.kit",
            &["history/store"],
            &[
                "--checkpoint",
                "archives/checkpoint-damaged/head.checkpoint",
            ],
            22,
            "The checkpoint that the owner gave does not verify, so the check did not happen.",
        );
    }
    if l.lacks("checkpoint-other-vault") {
        let (dir, s) = l.vault("checkpoint-other-vault")?;
        fs::write(dir.join("head.checkpoint"), s.checkpoint())?;
        fs::remove_dir_all(dir.join("store"))?;
        fs::remove_file(dir.join("vault.kit"))?;
        l.push(
            "checkpoint-other-vault",
            "inspect",
            "history/vault.kit",
            &["history/store"],
            &[
                "--checkpoint",
                "archives/checkpoint-other-vault/head.checkpoint",
            ],
            23,
            "The checkpoint that the owner gave is of another vault.",
        );
    }
    Ok(())
}

/// Operations that break a rule of the tree, and nested trash.
fn tree_cases(l: &mut Later) -> Result<()> {
    let skipped = |n: usize| format!("{n} catalog operations break a rule and were skipped");
    if l.lacks("tree-root-operations") {
        let (_, mut s) = l.vault("tree-root-operations")?;
        let root = s.state.root();
        let dir = folder(&mut s, root, b"Folder")?;
        create_file(&mut s, root, b"kept.txt", b"kept\n", 1_700_000_000)?;
        let mut place = op(OpKind::SetPlacement, root, None);
        place.placement = Some(b"policy".to_vec());
        commit_unchecked(
            &s,
            vec![
                op(OpKind::Purge, root, None),
                op(OpKind::Trash, root, None),
                op(OpKind::Move, root, Some(dir)),
                place,
            ],
            &[],
        )?;
        let c = l.push(
            "tree-root-operations",
            "restore",
            "tree-root-operations/vault.kit",
            &["tree-root-operations/store"],
            &[],
            0,
            "A faulty client purges, trashes and moves the root and sets its placement. Each operation is skipped and counted.",
        );
        expect_files(c, &[("kept.txt", b"kept\n")]);
        c["expect"]["stdoutContains"] = json!(skipped(4));
    }
    if l.lacks("tree-reused-version") {
        let (_, mut s) = l.vault("tree-reused-version")?;
        let root = s.state.root();
        create_file(&mut s, root, b"first.txt", b"first\n", 1_700_000_000)?;
        let staged = s.stage_bytes(b"second\n", 1_700_000_000 * 1_000_000_000, "")?;
        let file = |name: &[u8], staged: &StagedVersion| {
            let mut o = op(OpKind::CreateFile, Id::random(), Some(root));
            o.name = Some(name.to_vec());
            o.version_id = Some(staged.version_id);
            o.manifest_digest = Some(staged.manifest_digest);
            o
        };
        let mut no_version = file(b"no version.txt", &staged);
        no_version.version_id = None;
        commit_unchecked(
            &s,
            vec![
                no_version,
                file(b"second.txt", &staged),
                file(b"again.txt", &staged),
            ],
            std::slice::from_ref(&staged),
        )?;
        let c = l.push(
            "tree-reused-version",
            "restore",
            "tree-reused-version/vault.kit",
            &["tree-reused-version/store"],
            &[],
            0,
            "One new file names no version and another the version of a file before it. Neither exists in the tree.",
        );
        expect_files(c, &[("first.txt", b"first\n"), ("second.txt", b"second\n")]);
        c["expect"]["stdoutContains"] = json!(skipped(2));
    }
    if l.lacks("tree-restore-cycle") {
        let (_, mut s) = l.vault("tree-restore-cycle")?;
        let root = s.state.root();
        let a = folder(&mut s, root, b"A")?;
        let b = folder(&mut s, a, b"B")?;
        create_file(&mut s, a, b"precious.txt", b"precious\n", 1_700_000_000)?;
        s.trash("/A")?;
        commit_unchecked(&s, vec![op(OpKind::RestoreFromTrash, a, Some(b))], &[])?;
        let c = l.push(
            "tree-restore-cycle",
            "restore",
            "tree-restore-cycle/vault.kit",
            &["tree-restore-cycle/store"],
            &["--include-trash"],
            0,
            "A folder is restored from the trash into its own subfolder. The operation is skipped and the folder stays in the trash.",
        );
        expect_files(c, &[("Restored trash/A/precious.txt", b"precious\n")]);
        c["expect"]["files"]["restore-name-map.json"] = Value::Null;
        c["expect"]["stdoutContains"] = json!("1 catalog operation breaks a rule and was skipped");
    }
    if l.lacks("trash-nested") {
        let (_, mut s) = l.vault("trash-nested")?;
        let root = s.state.root();
        let a = folder(&mut s, root, b"A")?;
        let b = folder(&mut s, a, b"B")?;
        create_file(&mut s, a, b"f.txt", b"f\n", 1_700_000_000)?;
        create_file(&mut s, a, b"g.txt", b"g\n", 1_700_000_000)?;
        create_file(&mut s, b, b"deep.txt", b"deep\n", 1_700_000_000)?;
        s.trash("/A/f.txt")?;
        s.trash("/A/B/deep.txt")?;
        s.trash("/A")?;
        let c = l.push(
            "trash-nested",
            "restore",
            "trash-nested/vault.kit",
            &["trash-nested/store"],
            &["--include-trash"],
            0,
            "Files were in the trash before their folder followed them. They come back at their place in the folder.",
        );
        expect_files(
            c,
            &[
                ("Restored trash/A/f.txt", b"f\n"),
                ("Restored trash/A/g.txt", b"g\n"),
                ("Restored trash/A/B/deep.txt", b"deep\n"),
            ],
        );
        c["expect"]["files"]["restore-name-map.json"] = Value::Null;
    }
    Ok(())
}

/// Selections of the history archive, right and wrong ones.
fn selection_cases(l: &mut Later) -> Result<()> {
    if !l.lacks("trash-with-path") {
        return Ok(());
    }
    let all = l
        .cases
        .iter()
        .find(|c| c["name"] == "history-restore-all")
        .ok_or("history")?["expect"]["files"]
        .clone();
    let pick = |names: &[(&str, &str)]| {
        let map: BTreeMap<&str, &Value> =
            names.iter().map(|(to, from)| (*to, &all[*from])).collect();
        json!(map)
    };
    let (kit, stores) = ("history/vault.kit", &["history/store"][..]);
    let trash = [
        "Restored trash/final report.txt",
        "Restored trash/final report (rev 8).txt",
        "Restored trash/final report (rev 11).txt",
    ];
    let mut files: Vec<(&str, &str)> = trash.iter().map(|t| (*t, *t)).collect();
    files.push(("Photos/large.bin", "Photos/large.bin"));
    files.push(("restore-name-map.json", "restore-name-map.json"));
    l.push(
        "trash-with-path",
        "restore",
        kit,
        stores,
        &["--path", "/Photos", "--include-trash"],
        0,
        "One folder with the trash: what was trashed in it or below it restores as well.",
    )["expect"]["files"] = pick(&files);
    l.push(
        "trash-left-out",
        "restore",
        kit,
        stores,
        &["--current-only"],
        0,
        "A restore without the trash says that it left the trash out.",
    )["expect"]["stdoutContains"] =
        json!("1 item in the trash was not restored; add --include-trash to restore it");
    l.push(
        "version-one",
        "restore",
        kit,
        stores,
        &["--path", "/Documents/notes.md", "--version", "15"],
        0,
        "One retained version by the number of its revision.",
    )["expect"]["files"] = pick(&[
        ("notes (rev 15).md", "Documents/notes (rev 15).md"),
        ("restore-name-map.json", "restore-name-map.json"),
    ]);
    for (name, extra, says, desc) in [
        (
            "version-unknown",
            &["--path", "/Documents/notes.md", "--version", "99"][..],
            "it has versions from revisions",
            "A version that the file does not have: nothing is created, and the message lists the revisions.",
        ),
        (
            "version-of-a-folder",
            &["--version", "15"][..],
            "--version needs --path to name one file",
            "A version without a file.",
        ),
        (
            "revision-above-head",
            &["--revision", "99"][..],
            "the highest available revision is 16",
            "A revision that nothing names: the reader never restores another state instead.",
        ),
        (
            "branch-unknown",
            &["--branch", "ffffffffffffffff"][..],
            "of the digest of one",
            "A branch that no head has, on a history without a fork.",
        ),
    ] {
        let c = l.push(name, "restore", kit, stores, extra, 2, desc);
        c["expect"]["files"] = json!({});
        c["expect"]["stdoutContains"] = json!(says);
    }
    Ok(())
}

/// One revision of a folder or of the whole vault, on the history archive.
fn version_cases(l: &mut Later) -> Result<()> {
    if !l.lacks("version-in-folder") {
        return Ok(());
    }
    let all = l
        .cases
        .iter()
        .find(|c| c["name"] == "history-restore-all")
        .ok_or("history")?["expect"]["files"]
        .clone();
    let (kit, stores) = ("history/vault.kit", &["history/store"][..]);
    let pick = |names: &[&str]| {
        let map: BTreeMap<&str, &Value> = names.iter().map(|n| (*n, &all[*n])).collect();
        json!(map)
    };
    l.push(
        "version-in-folder",
        "restore",
        kit,
        stores,
        &["--path", "/Documents", "--version", "15"],
        0,
        "In a folder, only the files that the revision committed, each in that version.",
    )["expect"]["files"] = pick(&["Documents/notes (rev 15).md", "restore-name-map.json"]);
    l.push(
        "version-in-vault-with-trash",
        "restore",
        kit,
        stores,
        &["--path", "/", "--version", "8", "--include-trash"],
        0,
        "One revision of the whole vault, whose file is in the trash.",
    )["expect"]["files"] = pick(&[
        "Restored trash/final report (rev 8).txt",
        "restore-name-map.json",
    ]);
    let c = l.push(
        "version-not-in-folder",
        "restore",
        kit,
        stores,
        &["--path", "/Photos", "--version", "8"],
        2,
        "Only a file in the trash has the version, and the trash is not included.",
    );
    c["expect"]["files"] = json!({});
    c["expect"]["stdoutContains"] = json!("nothing in /Photos has a version from revision 8");
    Ok(())
}

fn name_cases(l: &mut Later) -> Result<()> {
    const AT: i64 = 1_700_000_000;
    if l.lacks("names-reserved") {
        let (_, mut s) = l.vault("names-reserved")?;
        let root = s.state.root();
        let mut files: BTreeMap<String, Value> = BTreeMap::new();
        for (name, written) in [
            (".drive-restore", ".drive-restore ~1"),
            ("Restored trash", "Restored trash ~1"),
            ("Unverified salvage", "Unverified salvage ~1"),
        ] {
            let dir = folder(&mut s, root, name.as_bytes())?;
            create_file(&mut s, dir, b"inside.txt", name.as_bytes(), AT)?;
            files.insert(format!("{written}/inside.txt"), json!(b3(name.as_bytes())));
        }
        create_file(&mut s, root, b"restore-name-map.json", b"mine\n", AT)?;
        files.insert("restore-name-map ~1.json".into(), json!(b3(b"mine\n")));
        create_file(&mut s, root, b"old.txt", b"old\n", AT)?;
        s.trash("/old.txt")?;
        files.insert("Restored trash/old.txt".into(), json!(b3(b"old\n")));
        files.insert("restore-name-map.json".into(), Value::Null);
        l.push(
            "names-reserved",
            "restore",
            "names-reserved/vault.kit",
            &["names-reserved/store"],
            &["--include-trash"],
            0,
            "The vault holds entries with the names that the reader uses at the output root. They restore under mapped names.",
        )["expect"]["files"] = json!(files);
    }
    if l.lacks("names-long-versions") {
        let (_, mut s) = l.vault("names-long-versions")?;
        let root = s.state.root();
        let mut files: BTreeMap<String, Value> = BTreeMap::new();
        // Revisions: 1 root, then two for each file.
        for (i, (name, cut)) in [
            (
                format!("{}.txt", "n".repeat(251)),
                format!("{} (rev 2).txt", "n".repeat(243)),
            ),
            (
                format!("{}.text", "\u{e9}".repeat(125)),
                format!("{} (rev 4).text", "\u{e9}".repeat(121)),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let old = format!("old {i}\n");
            let new = format!("new {i}\n");
            let node = create_file(&mut s, root, name.as_bytes(), old.as_bytes(), AT)?;
            add_version(&mut s, node, new.as_bytes(), AT + 60)?;
            files.insert(name, json!(b3(new.as_bytes())));
            files.insert(cut, json!(b3(old.as_bytes())));
        }
        files.insert("restore-name-map.json".into(), Value::Null);
        l.push(
            "names-long-versions",
            "restore",
            "names-long-versions/vault.kit",
            &["names-long-versions/store"],
            &[],
            0,
            "Names of 255 bytes with a retained version: the base is cut at a character so that the suffix fits.",
        )["expect"]["files"] = json!(files);
    }
    if l.lacks("names-control") {
        let (_, mut s) = l.vault("names-control")?;
        let root = s.state.root();
        let name = "a\u{1b}[2K\noutcome: complete\u{202e}.txt";
        create_file(&mut s, root, name.as_bytes(), b"control\n", AT)?;
        l.push(
            "names-control",
            "list",
            "names-control/vault.kit",
            &["names-control/store"],
            &[],
            0,
            "A name with an escape sequence and a line break is listed with escapes.",
        )["expect"]["stdoutContains"] = json!("a\\u{1b}[2K\\u{a}outcome: complete\\u{202e}.txt");
        let c = l.push(
            "names-control-restore",
            "restore",
            "names-control/vault.kit",
            &["names-control/store"],
            &[],
            0,
            "The same name is restored exactly.",
        );
        expect_files(c, &[(name, b"control\n")]);
    }
    Ok(())
}

/// A history with a lost revision that starts from a snapshot (format
/// section 17.1).
fn snapshot_start_cases(l: &mut Later) -> Result<()> {
    if !l.lacks("snapshot-bridges-gap") {
        return Ok(());
    }
    // Each archive lacks one revision and holds the snapshot that `change`
    // makes of the genuine one.
    type Change = fn(&mut drive_archive::model::Snapshot);
    let make = |l: &Later, name: &str, lost: u64, forger: bool, change: Change| -> Result<u64> {
        let (dir, mut s) = l.vault(name)?;
        let root = s.state.root();
        let docs = folder(&mut s, root, b"Documents")?;
        let a = create_file(&mut s, docs, b"a.txt", b"a 1\n", 1_700_000_100)?;
        add_version(&mut s, a, b"a 2\n", 1_700_000_200)?;
        create_file(&mut s, docs, b"old.txt", b"old\n", 1_700_000_300)?;
        s.trash("/Documents/old.txt")?;
        let number = s.head().0;
        let mut snapshot = drive_archive::model::Snapshot::open(&s.snapshot()?)?.snapshot;
        change(&mut snapshot);
        let vault = s.state.vault();
        let bytes = if forger {
            snapshot.seal(&SigningKey::generate())
        } else {
            snapshot.seal(&s.keys.device)
        };
        s.store.put(&layout::new_record_key(&vault), &bytes)?;
        create_file(&mut s, docs, b"later.txt", b"later\n", 1_700_000_400)?;
        for path in &revision_files(&dir.join("store"), &vault)?[&lost] {
            fs::remove_file(path)?;
        }
        Ok(number)
    };
    let files: [(&str, &[u8]); 4] = [
        ("Documents/a (rev 3).txt", b"a 1\n"),
        ("Documents/a.txt", b"a 2\n"),
        ("Documents/later.txt", b"later\n"),
        ("Restored trash/old.txt", b"old\n"),
    ];
    let restored = |c: &mut Value, n: u64| {
        expect_files(c, &files);
        c["expect"]["files"]["restore-name-map.json"] = Value::Null;
        c["expect"]["stdoutContains"] = json!(format!(
            "restored from the snapshot of revision {n}; history incomplete"
        ));
    };

    let n = make(l, "snapshot-bridges-gap", 1, false, |_| {})?;
    let from = n.to_string();
    let start = ["--include-trash", "--from-snapshot", &from];
    let (kit, store) = (
        "snapshot-bridges-gap/vault.kit",
        "snapshot-bridges-gap/store",
    );
    let c = l.push(
        "snapshot-bridges-gap",
        "restore",
        kit,
        &[store],
        &start,
        21,
        "Revision 1 is lost. The restore starts at the snapshot that the owner names, follows the revision after it, and still says that the history is incomplete.",
    );
    restored(c, n);
    let c = l.push(
        "snapshot-offered-for-a-gap",
        "restore",
        kit,
        &[store],
        &[],
        21,
        "Revision 1 is lost. Without the option nothing is restored, and the message names the snapshot that can be used.",
    );
    c["expect"]["files"] = json!({});
    c["expect"]["stdoutContains"] = json!(format!("--from-snapshot {n}"));
    let c = l.push(
        "snapshot-start-absent",
        "restore",
        kit,
        &[store],
        &["--from-snapshot", "3"],
        2,
        "No source holds a snapshot of the named revision.",
    );
    c["expect"]["files"] = json!({});

    let n = make(l, "snapshot-without-key", 3, false, |s| {
        s.key_envelope = None
    })?;
    let c = l.push(
        "snapshot-without-key",
        "restore",
        "snapshot-without-key/vault.kit",
        &["snapshot-without-key/store"],
        &start,
        21,
        "A snapshot of an older writer has no envelope of its key. The key of revision 1 opens it, and revision 3 is lost.",
    );
    restored(c, n);

    let refused: [(&str, bool, Change, &str); 4] = [
        (
            "snapshot-start-forged",
            true,
            |s| s.signer_device = Id::random(),
            "The snapshot is signed by a device without a grant.",
        ),
        (
            "snapshot-start-other-signer",
            true,
            |_| {},
            "The snapshot names the owner device, and another key signed it.",
        ),
        (
            "snapshot-start-less-authority",
            false,
            |s| {
                s.authority.pop();
                s.authority.insert(0, s.authority[0].clone());
            },
            "The authority entries of the snapshot do not follow from the trust anchor.",
        ),
        (
            "snapshot-start-other-manifests",
            false,
            |s| {
                s.manifest_digests.pop();
            },
            "The manifest list of the snapshot is not that of its image.",
        ),
    ];
    for (name, forger, change, why) in refused {
        make(l, name, 1, forger, change)?;
        let c = l.push(
            name,
            "restore",
            &format!("{name}/vault.kit"),
            &[&format!("{name}/store")],
            &start,
            22,
            &format!("{why} It is refused, and nothing is restored."),
        );
        c["expect"]["files"] = json!({});
    }
    let c = l.push(
        "snapshot-start-not-needed",
        "restore",
        "snapshot/vault.kit",
        &["snapshot/store"],
        &["--from-snapshot", "23"],
        2,
        "The history is whole, so the option is refused.",
    );
    c["expect"]["files"] = json!({});
    Ok(())
}

/// Damage and faulty writers that the readers once judged differently.
fn same_outcome_cases(l: &mut Later) -> Result<()> {
    if l.lacks("checkpoint-in-archive") {
        let (dir, vault) = l.history_records("checkpoint-in-archive")?;
        let store = dir.join("store");
        let head = fs::read(l.out.join("archives/history/head.checkpoint"))?;
        fs::write(store.join(layout::new_record_key(&vault)), &head)?;
        let files = revision_files(&store, &vault)?;
        let last = files.values().next_back().ok_or("no revisions")?;
        for path in last {
            fs::remove_file(path)?;
        }
        l.push(
            "checkpoint-in-archive",
            "inspect",
            "history/vault.kit",
            &["checkpoint-in-archive/store"],
            &[],
            21,
            "The newest revision is lost, and a checkpoint among the records names it.",
        )["expect"]["stdoutContains"] = json!("lag or replay an old head");
    }
    if l.lacks("checkpoint-before-revocation") {
        let (dir, mut s) = l.vault("checkpoint-before-revocation")?;
        // A second owner device that is removed later.
        let second = SigningKey::generate();
        let own = s.history.head().ok_or("head")?.state.grants.values().next();
        let mut grant = own.ok_or("grant")?.grant.clone();
        grant.grant_id = Id::random();
        grant.device_id = Id::random();
        grant.device_signing_key = second.public();
        let (vault, id, device) = (grant.vault_id, grant.grant_id, grant.device_id);
        s.commit_authority(vec![AuthorityChange::Grant(grant)])?;
        let checkpoint = |number: u64, digest| {
            drive_archive::model::Checkpoint {
                vault_id: vault,
                number,
                digest,
                time: 1_800_000_000,
                signer_device: device,
            }
            .seal(&second)
        };
        let (number, digest) = s.head();
        fs::write(dir.join("before.checkpoint"), checkpoint(number, digest))?;
        s.commit_authority(vec![AuthorityChange::Revocation {
            vault_id: vault,
            grant_id: id,
        }])?;
        let (number, digest) = s.head();
        fs::write(dir.join("above.checkpoint"), checkpoint(number + 1, digest))?;
        let root = s.state.root();
        folder(&mut s, root, b"After")?;
        let (number, digest) = s.head();
        fs::write(dir.join("after.checkpoint"), checkpoint(number, digest))?;
        // Without the last revision, `above` names one above the head.
        let short = dir.join("short");
        copy_dir(&dir.join("store"), &short)?;
        for path in &revision_files(&short, &vault)?[&number] {
            fs::remove_file(path)?;
        }
        for (name, file, store, exit, why) in [
            ("checkpoint-before-revocation", "before", "store", 0,
             "An owner device signed the checkpoint and was removed after the revision that it names. The checkpoint counts."),
            ("checkpoint-after-revocation", "after", "store", 22,
             "The checkpoint names a revision after the removal of the device that signed it."),
            ("checkpoint-above-revocation", "above", "short", 22,
             "A removed device signed a checkpoint for a revision above the head."),
        ] {
            l.push(
                name,
                "inspect",
                "checkpoint-before-revocation/vault.kit",
                &[&format!("checkpoint-before-revocation/{store}")],
                &["--checkpoint", &format!("archives/checkpoint-before-revocation/{file}.checkpoint")],
                exit,
                why,
            );
        }
    }
    // One damaged byte in the only manifest of a version.
    for (name, exit, why) in [
        ("damage-manifest-signature", 22,
         "The signature of a manifest is damaged. The record is there, so the version is damaged and not missing."),
        ("damage-manifest-frame", 20,
         "The body of a manifest cannot be decoded. The damaged record is reported, and the manifest is missing."),
    ] {
        if !l.lacks(name) {
            continue;
        }
        let (dir, mut s) = l.vault(name)?;
        let root = s.state.root();
        create_file(&mut s, root, b"good.txt", b"good\n", 1_700_000_000)?;
        create_file(&mut s, root, b"lost.txt", b"lost\n", 1_700_000_000)?;
        let node = s.catalog.nodes.values().find(|n| n.name == b"lost.txt");
        let digest = node.ok_or("node")?.versions[0].manifest_digest;
        let records = dir.join("store").join(layout::records_prefix(&s.state.vault()));
        for entry in fs::read_dir(records)? {
            let path = entry?.path();
            let mut b = fs::read(&path)?;
            if Digest::of(&b) == digest {
                // The last byte belongs to the signature; the first tag of
                // the body follows the header.
                let body = drive_archive::record::parse(&b)?.body.to_vec();
                let start = b.windows(body.len()).position(|w| w == body).ok_or("body")?;
                let at = if name.ends_with("frame") { start } else { b.len() - 1 };
                b[at] ^= 0x40;
                fs::write(&path, &b)?;
            }
        }
        let c = l.push(
            name, "restore", &format!("{name}/vault.kit"), &[&format!("{name}/store")], &[], exit, why,
        );
        expect_files(c, &[("good.txt", b"good\n")]);
    }
    for (name, why) in [
        (
            "manifest-other-version",
            "A faulty writer bound a manifest that names another version.",
        ),
        (
            "manifest-other-scope",
            "A faulty writer bound a manifest of another scope.",
        ),
    ] {
        if !l.lacks(name) {
            continue;
        }
        let (dir, mut s) = l.vault(name)?;
        let root = s.state.root();
        create_file(&mut s, root, b"good.txt", b"good\n", 1_700_000_000)?;
        let mut staged = s.stage_bytes(b"odd\n", 1_700_000_000 * 1_000_000_000, "")?;
        if name == "manifest-other-version" {
            staged.version_id = Id::random();
        } else {
            let vault = s.state.vault();
            let mut found = None;
            for entry in fs::read_dir(dir.join("store").join(layout::records_prefix(&vault)))? {
                let b = fs::read(entry?.path())?;
                if Digest::of(&b) == staged.manifest_digest {
                    found = Some(b);
                }
            }
            let mut m = drive_archive::model::Manifest::open(&found.ok_or("manifest")?)?.manifest;
            m.scope_id = Id::random();
            let b = m.seal(&s.keys.device);
            staged.manifest_digest = Digest::of(&b);
            s.store.put(&layout::new_record_key(&vault), &b)?;
        }
        let mut o = op(OpKind::CreateFile, Id::random(), Some(root));
        o.name = Some(b"odd.txt".to_vec());
        o.version_id = Some(staged.version_id);
        o.manifest_digest = Some(staged.manifest_digest);
        commit_unchecked(&s, vec![o], std::slice::from_ref(&staged))?;
        let c = l.push(
            name,
            "restore",
            &format!("{name}/vault.kit"),
            &[&format!("{name}/store")],
            &[],
            22,
            &format!("{why} The file is damaged, and everything else restores."),
        );
        expect_files(c, &[("good.txt", b"good\n")]);
    }
    if l.lacks("kit-passphrase-lines") {
        let file = "archives/kit-passphrase/passphrase-lines.txt";
        fs::write(l.out.join(file), "correct horse battery\r\na note\n")?;
        l.push(
            "kit-passphrase-lines",
            "inspect",
            "kit-passphrase/vault.kit",
            &["history/store"],
            &["--passphrase-file", file],
            0,
            "The passphrase is the first line of its file, without its line ending.",
        );
    }
    if l.lacks("kit-passphrase-work") {
        let dir = l.out.join("archives/kit-passphrase-work");
        fs::create_dir_all(&dir)?;
        let pass = age::secrecy::SecretString::from("correct horse battery".to_string());
        let mut body = vec![1u8];
        body.extend(drive_archive::crypto::seal_passphrase(
            b"kit",
            pass,
            Some(10),
        ));
        let at = body.windows(4).position(|w| w == b" 10\n").ok_or("work")?;
        body[at + 1..at + 3].copy_from_slice(b"23");
        let sum = blake3::hash(&body);
        body.extend(&sum.as_bytes()[..16]);
        let block = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &body);
        fs::write(
            dir.join("vault.kit"),
            format!(
                "-----BEGIN DRIVE RECOVERY KEY-----\n{block}\n-----END DRIVE RECOVERY KEY-----\n"
            ),
        )?;
        l.push(
            "kit-passphrase-work",
            "inspect",
            "kit-passphrase-work/vault.kit",
            &["history/store"],
            &[
                "--passphrase-file",
                "archives/kit-passphrase/passphrase.txt",
            ],
            12,
            "The kit asks for more work than any reader does. The passphrase is not called wrong.",
        );
    }
    if l.lacks("damage-bootstrap-anchor") {
        let (dir, vault) = l.history_records("damage-bootstrap-anchor")?;
        let path = dir.join("store/archive/bootstrap").join(vault.hex());
        let mut b = fs::read(&path)?;
        let anchor = drive_archive::model::Bootstrap::open(&b)?.0.trust_anchor;
        let at = b.windows(32).position(|w| w == anchor).ok_or("anchor")?;
        b[at] ^= 1;
        fs::write(&path, &b)?;
        l.push(
            "damage-bootstrap-anchor",
            "inspect",
            "history/vault.kit",
            &["damage-bootstrap-anchor/store"],
            &[],
            22,
            "One byte of the trust anchor in the bootstrap is damaged. The kit is right, so this is not a wrong key.",
        );
    }
    Ok(())
}

/// Decisions that nobody forged, which the rules against false ones leave as
/// they are.
fn honest_cases(l: &mut Later) -> Result<()> {
    let own = |s: &Session| Peer {
        id: s.state.device(),
        key: SigningKey::from_seed(&s.keys.device.seed()),
    };
    let name = "continuation-before-own-removal";
    if l.lacks(name) {
        let (dir, mut s) = l.vault(name)?;
        add_file(&mut s, "before.txt")?;
        let peer = enroll(&mut s, caps::ALL)?;
        let (on, state) = (head_of(&s), s.state.clone());
        let lost = forge(&s, on, &own(&s), |_| {})?;
        forge(&s, on, &peer, |r| r.continuation = abandon(lost))?;
        let mut s = session(&dir.join("store"), state)?;
        s.revoke_device(peer.id)?;
        add_file(&mut s, "after.txt")?;
        let (kit, store) = (format!("{name}/vault.kit"), format!("{name}/store"));
        let c = l.push(name, "restore", &kit, &[&store], &[], 0, "An owner device resolved a fork and was removed later. What it decided before its removal still counts.");
        expect_files(
            c,
            &[("before.txt", b"before.txt"), ("after.txt", b"after.txt")],
        );
    }
    let name = "continuation-over-a-removal";
    if l.lacks(name) {
        let (_, mut s) = l.vault(name)?;
        add_file(&mut s, "kept.txt")?;
        let peer = enroll(&mut s, caps::ALL)?;
        let on = head_of(&s);
        s.revoke_device(peer.id)?;
        add_file(&mut s, "given-up.txt")?;
        let end = head_of(&s);
        let old = Identity::parse(&s.state.earlier_epochs[0].catalog_key)?;
        forge(&s, on, &own(&s), |r| {
            r.access_epoch = 1;
            let body = drive_archive::model::RevisionBody::default().encode();
            r.body = drive_archive::crypto::seal(&body, &[&old.recipient()]);
            r.continuation = abandon(end);
        })?;
        let (kit, store) = (format!("{name}/vault.kit"), format!("{name}/store"));
        let c = l.push(name, "restore", &kit, &[&store], &[], 0, "An owner device that no branch removed gives up a branch that removed another device. The removal goes with that branch.");
        expect_files(c, &[("kept.txt", b"kept.txt")]);
    }
    Ok(())
}

/// Access epochs around a snapshot that a history starts from.
fn epoch_snapshot_cases(l: &mut Later) -> Result<()> {
    let lose_first = |dir: &Path, s: &Session| -> Result<()> {
        for path in &revision_files(&dir.join("store"), &s.state.vault())?[&1] {
            fs::remove_file(path)?;
        }
        Ok(())
    };
    let put = |s: &Session, bytes: &[u8]| {
        s.store
            .put(&layout::new_record_key(&s.state.vault()), bytes)
    };
    let name = "snapshot-start-false-epoch";
    if l.lacks(name) {
        let (dir, mut s) = l.vault(name)?;
        add_file(&mut s, "good.txt")?;
        let peer = enroll(&mut s, caps::READ | caps::CONTRIBUTE)?;
        put(&s, &s.snapshot()?)?;
        forge(&s, head_of(&s), &peer, |r| r.access_epoch += 1)?;
        lose_first(&dir, &s)?;
        let from = head_of(&s).0.to_string();
        let (kit, store) = (format!("{name}/vault.kit"), format!("{name}/store"));
        let c = l.push(name, "restore", &kit, &[&store], &["--from-snapshot", &from], 21, "After the snapshot that the history starts from, a device without manage starts an access epoch: that revision does not verify.");
        expect_files(c, &[("good.txt", b"good.txt")]);
    }
    let name = "snapshot-of-earlier-epoch";
    if l.lacks(name) {
        let (dir, mut s) = l.vault(name)?;
        add_file(&mut s, "a.txt")?;
        let peer = enroll(&mut s, caps::ALL)?;
        let (number, catalog) = (head_of(&s).0, s.catalog.clone());
        s.revoke_device(peer.id)?;
        put(&s, &s.snapshot_of(number, &catalog)?)?;
        add_file(&mut s, "after.txt")?;
        lose_first(&dir, &s)?;
        let from = number.to_string();
        let (kit, store) = (format!("{name}/vault.kit"), format!("{name}/store"));
        let c = l.push(name, "restore", &kit, &[&store], &["--from-snapshot", &from], 21, "The snapshot is of the access epoch before a removal, and was written after it. Its envelope holds the key of its own image, and the next epoch follows from it.");
        expect_files(c, &[("a.txt", b"a.txt"), ("after.txt", b"after.txt")]);
    }
    Ok(())
}

/// The document that `export-catalog` writes for the head of a session,
/// without the freshness text.
fn export_of(s: &mut Session) -> Result<Value> {
    use base64::Engine;
    s.reload()?;
    let hidden = s.catalog.system_area();
    let mut nodes = Vec::new();
    for n in s.catalog.nodes.values() {
        if Some(n.id) == s.catalog.root || hidden.contains(&n.id) {
            continue;
        }
        let mut versions = Vec::new();
        for v in &n.versions {
            let m = s
                .archive
                .manifest(&v.manifest_digest, &s.history, v.revision)?;
            let key = s.archive.version_key(m, &s.device_keyring())?;
            let secret = m.manifest.open_secret(&key)?;
            versions.push(json!({
                "versionId": v.version_id.hex(),
                "manifestDigest": v.manifest_digest.hex(),
                "revision": v.revision,
                "current": n.current_version().map(|c| c.version_id) == Some(v.version_id),
                "purged": v.purged,
                "size": secret.size,
                "fileDigest": secret.file_digest.hex(),
                "mtimeNs": secret.mtime_ns,
            }));
        }
        nodes.push(json!({
            "nodeId": n.id.hex(),
            "kind": if n.versions.is_empty() { "folder" } else { "file" },
            "parentId": n.parent.hex(),
            "nameBase64": base64::engine::general_purpose::STANDARD.encode(&n.name),
            "name": n.name_text(),
            "path": s.catalog.display_path(n.id),
            "mtimeNs": n.mtime_ns,
            "trashed": n.trashed.as_ref().map(|t| json!({
                "revision": t.revision, "originalParent": t.original_parent.hex() })),
            "purged": n.purged,
            "versions": versions,
        }));
    }
    Ok(json!({
        "format": "drive-catalog-export/1",
        "vaultId": s.state.vault().hex(),
        "revision": s.catalog.revision,
        "headDigest": s.head().1.hex(),
        "rootId": s.state.root().hex(),
        "nodes": nodes,
    }))
}

/// Adds a case that exports the catalog of the archive `archive`.
fn push_export(l: &mut Later, name: &str, archive: &str, doc: Value, text: &str) {
    let (kit, store) = (format!("{archive}/vault.kit"), format!("{archive}/store"));
    let to = ["--output", "{output}/catalog.json"];
    let c = l.push(name, "export-catalog", &kit, &[&store], &to, 0, text);
    c["expect"]["json"] = json!({ "catalog.json": doc });
}

/// Who may say where the archive lives, and a foreign kit at a fork.
fn storage_root_cases(l: &mut Later) -> Result<()> {
    for (name, held, exit, text) in [
        (
            "storage-root-by-contributor",
            caps::READ | caps::CONTRIBUTE,
            21,
            "A device without manage adds a storage root: the revision does not verify.",
        ),
        (
            "storage-root-by-owner",
            caps::ALL,
            0,
            "An owner device adds a storage root.",
        ),
    ] {
        if !l.lacks(name) {
            continue;
        }
        let (_, mut s) = l.vault(name)?;
        let peer = enroll(&mut s, held)?;
        let to = s.keys.catalog.recipient();
        forge(&s, head_of(&s), &peer, |r| {
            let body = RevisionBody {
                operations: Vec::new(),
                storage_roots: vec![StorageRoot {
                    target_id: Id::random(),
                    kind: "s3".into(),
                    location_hint: "s3://elsewhere/drive".into(),
                }],
            };
            r.body = drive_archive::crypto::seal(&body.encode(), &[&to]);
        })?;
        let (kit, store) = (format!("{name}/vault.kit"), format!("{name}/store"));
        let c = l.push(name, "inspect", &kit, &[&store], &[], exit, text);
        let hint = "s3://elsewhere/drive";
        c["expect"][if exit == 0 {
            "stdoutContains"
        } else {
            "stdoutExcludes"
        }] = json!(hint);
    }
    let name = "kit-foreign-at-fork";
    if l.lacks(name) {
        let (dir, mut s) = l.vault(name)?;
        let own = Peer {
            id: s.state.device(),
            key: SigningKey::from_seed(&s.keys.device.seed()),
        };
        let on = head_of(&s);
        add_file(&mut s, "branch.txt")?;
        forge(&s, on, &own, |_| {})?;
        let path = dir.join("vault.kit");
        let mut kit = match drive_archive::kit::Kit::parse(&fs::read_to_string(&path)?)? {
            drive_archive::kit::KitFile::Open(k) => k,
            _ => return Err("kit".into()),
        };
        kit.recovery_identity = Identity::generate();
        write_kit(&dir, &kit)?;
        let (kit, store) = (format!("{name}/vault.kit"), format!("{name}/store"));
        let c = l.push(name, "inspect", &kit, &[&store], &[], 10, "A kit with another recovery key at a fork is the wrong key, before the fork is judged.");
        c["expect"]["stdoutExcludes"] = json!("conflicting histories");
    }
    Ok(())
}

/// Hostile names and the system area in the trash, and one entry of the
/// trash by its path.
fn trash_cases(l: &mut Later) -> Result<()> {
    let name = "hostile-trash";
    if l.lacks(name) {
        let (_, mut s) = l.vault(name)?;
        let (root, system) = (s.state.root(), s.state.system());
        let mut trashed = Vec::new();
        for (parent, file) in [
            (root, &b"ok.txt"[..]),
            (system, b"hidden.txt"),
            (root, b"../escape.txt"),
            (root, b"../../escape.txt"),
            (root, b"/tmp/drive-escape.txt"),
            (root, b".."),
            (root, b"a/b"),
        ] {
            let id = create_file(&mut s, parent, file, b"in the trash\n", 1_700_000_100)?;
            trashed.push(op(OpKind::Trash, id, None));
        }
        s.commit(trashed, &[])?;
        let (kit, store) = (format!("{name}/vault.kit"), format!("{name}/store"));
        let c = l.push(name, "restore", &kit, &[&store], &["--include-trash"], 30, "Trashed entries with traversal, absolute forms and slashes are refused, and a trashed entry of the system area stays out. Nothing is written outside the output; the safe file is restored.");
        expect_files(c, &[("Restored trash/ok.txt", b"in the trash\n")]);
        c["expect"]["files"]["restore-name-map.json"] = Value::Null;
        c["expect"]["outsideEmpty"] = json!(true);
    }
    if l.lacks("trash-path") {
        let of = |name: &str| {
            let c = l.cases.iter().find(|c| c["name"] == name);
            c.map(|c| c["expect"]["files"].clone())
                .ok_or(name.to_string())
        };
        let mut files = of("trash-with-path")?;
        files
            .as_object_mut()
            .ok_or("files")?
            .remove("Photos/large.bin");
        let path = ["--path", "/Photos/final report.txt", "--include-trash"];
        let (kit, stores) = ("history/vault.kit", &["history/store"][..]);
        l.push(
            "trash-path",
            "restore",
            kit,
            stores,
            &path,
            0,
            "One entry of the trash by its path. It lands in the folder of restored trash.",
        )["expect"]["files"] = files;
        let c = l.push("trash-path-alone", "restore", kit, stores, &path[..2], 2, "An entry of the trash by its path without the option for the trash: nothing is created, and the message names the option.");
        c["expect"]["files"] = json!({});
        c["expect"]["stdoutContains"] = json!("is in the trash; add --include-trash");
    }
    Ok(())
}

/// Two removed devices, so three access epochs that one kit opens.
fn rotation_cases(l: &mut Later) -> Result<()> {
    let (name, ended) = ("rotation", "epoch-ended");
    if !l.lacks("rotation-restore-all") {
        return Ok(());
    }
    let (dir, mut s) = l.vault(name)?;
    let root = s.state.root();
    add_file(&mut s, "one.txt")?;
    for (theirs, ours) in [("two.txt", "three.txt"), ("four.txt", "five.txt")] {
        // The device that is removed next adds a file itself.
        let peer = enroll(&mut s, caps::READ | caps::CONTRIBUTE)?;
        let staged = s.stage_bytes(theirs.as_bytes(), 1_700_000_000 * 1_000_000_000, "")?;
        let mut o = op(OpKind::CreateFile, Id::random(), Some(root));
        o.name = Some(theirs.as_bytes().to_vec());
        o.version_id = Some(staged.version_id);
        o.manifest_digest = Some(staged.manifest_digest);
        let (number, digest) = s.head();
        let staged = std::slice::from_ref(&staged);
        let bytes = s.sign_revision(number, digest, vec![o], staged, None, &peer.key, peer.id);
        s.store
            .put(&layout::new_record_key(&s.state.vault()), &bytes)?;
        s.reload()?;
        s.revoke_device(peer.id)?;
        add_file(&mut s, ours)?;
    }
    if s.state.access_epoch != 3 {
        return Err("two removals make the third epoch".into());
    }
    s.store
        .put(&layout::new_record_key(&s.state.vault()), &s.snapshot()?)?;
    let doc = export_of(&mut s)?;
    let (kit, store) = (format!("{name}/vault.kit"), format!("{name}/store"));
    let c = l.push("rotation-restore-all", "restore", &kit, &[&store], &["--current-only"], 0, "Two devices were removed, each in the first revision of a new access epoch. The kit opens the files of all three epochs, also those of the removed devices.");
    let files = ["one.txt", "two.txt", "three.txt", "four.txt", "five.txt"];
    expect_files(c, &files.map(|f| (f, f.as_bytes())));
    l.push(
        "rotation-snapshot",
        "inspect",
        &kit,
        &[&store],
        &[],
        0,
        "A snapshot in the third access epoch matches the replay across the epochs.",
    )["expect"]["stdoutContains"] = json!(format!(
        "snapshot of revision {} matches the replay",
        s.head().0
    ));
    push_export(
        l,
        "rotation-export",
        name,
        doc,
        "The catalog export of a history with three access epochs.",
    );

    let to = dir.with_file_name(ended);
    copy_dir(&dir.join("store"), &to.join("store"))?;
    fs::copy(dir.join("vault.kit"), to.join("vault.kit"))?;
    let own = Peer {
        id: s.state.device(),
        key: SigningKey::from_seed(&s.keys.device.seed()),
    };
    let s = session(&to.join("store"), s.state.clone())?;
    forge(&s, head_of(&s), &own, |r| r.access_epoch = 2)?;
    let (kit, store) = (format!("{ended}/vault.kit"), format!("{ended}/store"));
    l.push(
        ended,
        "inspect",
        &kit,
        &[&store],
        &[],
        21,
        "The newest revision names an access epoch that a later one ended: it does not verify.",
    );
    Ok(())
}

/// The tree after operations that are skipped, and of two versions that one
/// revision commits.
fn operation_cases(l: &mut Later) -> Result<()> {
    let name = "tree-purged-folder";
    if l.lacks(name) {
        let (_, mut s) = l.vault(name)?;
        let root = s.state.root();
        create_file(&mut s, root, b"kept.txt", b"kept\n", 1_700_000_100)?;
        let gone = folder(&mut s, root, b"Gone")?;
        let orphan = create_file(&mut s, gone, b"orphan.txt", b"orphan\n", 1_700_000_200)?;
        s.trash("/Gone/orphan.txt")?;
        // The purge of the folder takes what is in it, so the other file has
        // to be moved away before.
        let away = folder(&mut s, root, b"Away")?;
        let moved = create_file(&mut s, gone, b"moved.txt", b"moved\n", 1_700_000_300)?;
        s.trash("/Gone/moved.txt")?;
        commit_unchecked(&s, vec![op(OpKind::Move, moved, Some(away))], &[])?;
        s.reload()?;
        s.commit(vec![op(OpKind::Purge, gone, None)], &[])?;
        commit_unchecked(
            &s,
            vec![
                op(OpKind::RestoreFromTrash, moved, None),
                op(OpKind::RestoreFromTrash, orphan, None),
            ],
            &[],
        )?;
        let doc = export_of(&mut s)?;
        let skipped = s.catalog.anomalies.len();
        if skipped != 2 {
            return Err(format!("two broken operations: {:?}", s.catalog.anomalies).into());
        }
        let (kit, store) = (format!("{name}/vault.kit"), format!("{name}/store"));
        let c = l.push(name, "restore", &kit, &[&store], &["--current-only"], 0, "Two files are restored from the trash into a folder that was purged. Both operations are skipped.");
        expect_files(c, &[("kept.txt", b"kept\n")]);
        c["expect"]["stdoutContains"] = json!("2 catalog operations break a rule and were skipped");
        push_export(l, "tree-purged-folder-export", name, doc, "The catalog export with folders, versions, trash and purged entries after skipped operations.");
    }
    let name = "version-last-of-revision";
    if l.lacks(name) {
        let (_, mut s) = l.vault(name)?;
        let root = s.state.root();
        let file = create_file(&mut s, root, b"f.txt", b"one\n", 1_700_000_000)?;
        let mut ops = Vec::new();
        let mut staged = Vec::new();
        for data in [&b"two\n"[..], b"three\n"] {
            let v = s.stage_bytes(data, 1_700_000_000 * 1_000_000_000, "")?;
            let mut o = op(OpKind::AddVersion, file, None);
            o.version_id = Some(v.version_id);
            o.manifest_digest = Some(v.manifest_digest);
            ops.push(o);
            staged.push(v);
        }
        s.commit(ops, &staged)?;
        let number = s.head().0.to_string();
        let (kit, store) = (format!("{name}/vault.kit"), format!("{name}/store"));
        let extra = ["--path", "/f.txt", "--version", &number];
        let c = l.push(
            name,
            "restore",
            &kit,
            &[&store],
            &extra,
            0,
            "One revision commits two versions of a file. Its number selects the one that it left.",
        );
        expect_files(c, &[("f.txt", b"three\n")]);
    }
    Ok(())
}
