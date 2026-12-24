//! The recovery drill of the owner (RecoveryDrill.ownerDrill). A process that
//! knows neither the service nor the keys of this device opens the vault with
//! a kit that the owner chose, through an independent read path, and restores
//! a sample of files with the library of the recovery reader. This daemon
//! then compares the bytes on the disk with what it verified itself, removes
//! them, and keeps the time and the result. The kit and its passphrase are
//! never kept.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use age::secrecy::SecretString;
use drive_archive::catalog::{Node, NodeKind};
use drive_archive::kit::{Kit, KitFile};
use drive_archive::recover::{self, Options};
use drive_archive::Id;
use drive_client::Session;
use drive_recover::destnames::CollisionPolicy;
use drive_recover::restore::{restore_watched, RestoreOptions, Watch};
use drive_recover::Opened;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::access::{open_source_for, reader_process};
use crate::daemon::{read_kit, version_secret, Daemon};
use crate::keystore::AccessPath;

/// The files of one sample.
const FILES: usize = 6;
/// The newest files are always among them: an outdated kit does not open
/// those.
const NEWEST: usize = 2;
/// The bytes of one sample. A vault with larger files alone gives its
/// smallest one.
const BYTES: u64 = 256 * 1024 * 1024;
/// So many files are looked at for the sample.
const LOOKS: usize = 200;
/// The reasons that are kept.
const REASONS: usize = 20;

/// The last drill, as this device keeps it, sealed with its keys.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Drill {
    /// Unix seconds of its end.
    pub at: u64,
    pub seconds: u64,
    pub passed: bool,
    /// The name of the read path.
    pub path: String,
    /// The files that were restored and are what this device verified.
    pub files: u64,
    pub bytes: u64,
    /// All files that the vault shows there.
    pub vault_files: u64,
    /// The last revision in that storage, and the one of this device.
    pub root_head: u64,
    pub head: u64,
    /// Why it failed.
    pub problems: Vec<String>,
}

/// What the reading process is told, through its input alone.
#[derive(Serialize, Deserialize)]
struct Ask {
    path: AccessPath,
    kit: String,
    into: PathBuf,
    /// The head of this device, whose digest the answer names.
    head: u64,
    seed: u64,
}

/// A file as the reader restored it.
#[derive(Serialize, Deserialize)]
struct Sampled {
    /// The identifiers, in hex.
    node: String,
    version: String,
    path: String,
    /// Where it is in the folder of the drill.
    file: PathBuf,
}

#[derive(Default, Serialize, Deserialize)]
struct Found {
    vault: String,
    root_head: u64,
    root_digest: String,
    /// The digest at the head of the device, when the storage has it.
    at_head: Option<String>,
    vault_files: u64,
    sample: Vec<Sampled>,
    problems: Vec<String>,
}

/// One line of the reading process.
#[derive(Serialize, Deserialize)]
enum Line {
    /// Files and bytes that are done, and all.
    Progress(u64, u64, u64, u64),
    Found(Found),
}

/// The drill that runs, or none.
#[derive(Default)]
pub(crate) struct Running(Option<Arc<Run>>);

#[derive(Default)]
struct Run {
    stop: AtomicBool,
    /// Held also while the process is made, so that a stop never misses it.
    child: Mutex<Option<Child>>,
    amounts: Mutex<(u64, u64, u64, u64)>,
}

impl Run {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Ends the process and waits until it is gone.
    fn end(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(mut child) = self.child.lock().expect("child").take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

// -- The reading process -----------------------------------------------------------

fn say(line: &Line) {
    let mut out = std::io::stdout().lock();
    let _ = serde_json::to_writer(&mut out, line);
    let _ = out.write_all(b"\n").and_then(|()| out.flush());
}

/// Tells how far it is.
struct Told {
    files: u64,
    done: u64,
    bytes: u64,
    all: u64,
    last: std::cell::Cell<Instant>,
}

impl Watch for Told {
    fn part(&self, written: u64) {
        if self.last.get().elapsed() > Duration::from_millis(300) {
            self.last.set(Instant::now());
            say(&Line::Progress(
                self.files,
                self.done,
                self.bytes,
                self.all + written,
            ));
        }
    }
}

/// The other side of [`Daemon::drill_start`]: a program of its own.
pub fn read_sample() -> Result<(), String> {
    let mut request = Zeroizing::new(Vec::new());
    std::io::stdin()
        .read_to_end(&mut request)
        .map_err(|e| e.to_string())?;
    let ask: Ask = serde_json::from_slice(&request).map_err(|e| e.to_string())?;
    say(&Line::Found(sample(&ask)));
    Ok(())
}

fn sample(ask: &Ask) -> Found {
    let mut found = Found::default();
    let opened = (|| {
        let KitFile::Open(kit) = Kit::parse(&ask.kit).map_err(|e| vec![e.message])? else {
            return Err(vec!["the kit is protected".into()]);
        };
        let source =
            open_source_for(&ask.path, drive_recover::s3::PATIENCE).map_err(|why| vec![why])?;
        recover::open(kit, vec![source], &Options::default())
            .map_err(|f| crate::old::reasons(&f))
            .map(Opened::from)
    })();
    let o = match opened {
        Ok(o) => o,
        Err(why) => {
            found.problems = why;
            return found;
        }
    };
    found.vault = o.archive.bootstrap.vault_id.hex();
    found.problems = reasons(&o.outcomes);
    if let Some(h) = o.history.head() {
        (found.root_head, found.root_digest) = (h.number, h.digest.hex());
    }
    let chain = o.history.chain.iter().map(|&i| &o.history.nodes[i]);
    found.at_head = chain
        .filter(|n| n.number == ask.head)
        .map(|n| n.digest.hex())
        .next();
    if !found.problems.is_empty() {
        return found;
    }

    let system = o.catalog.system_area();
    let mut files: Vec<&Node> = (o.catalog.nodes.values().map(|n| &**n))
        .filter(|n| n.kind == NodeKind::File && !n.purged && n.current_version().is_some())
        .filter(|n| !system.contains(&n.id) && !o.catalog.in_trash(n.id))
        .collect();
    found.vault_files = files.len() as u64;
    if files.is_empty() {
        let why = "the vault holds no file there yet, so nothing was restored";
        found.problems.push(why.into());
        return found;
    }
    let chosen = choose(&o, &mut files, ask.seed, &mut found.problems);
    let all: (u64, u64) = (chosen.len() as u64, chosen.iter().map(|c| c.1).sum());
    let mut done = 0;
    for (i, (node, size)) in chosen.iter().enumerate() {
        say(&Line::Progress(all.0, i as u64, all.1, done));
        let path = o.catalog.display_path(node.id);
        let folder = PathBuf::from(i.to_string());
        let options = RestoreOptions {
            output: ask.into.join(&folder),
            path: Some(path.clone()),
            version_revision: None,
            current_only: true,
            include_trash: false,
            include_system: false,
            collision: CollisionPolicy::Skip,
            windows_names: false,
            salvage: false,
            ignore_space: false,
        };
        let told = Told {
            files: all.0,
            done: i as u64,
            bytes: all.1,
            all: done,
            last: Instant::now().into(),
        };
        let (report, out) = restore_watched(&o, &options, &told);
        found.problems.extend(reasons(&out));
        done += size;
        match report.written.first() {
            Some(file) if report.written_files == 1 => found.sample.push(Sampled {
                node: node.id.hex(),
                version: node.current_version().expect("filtered").version_id.hex(),
                file: folder.join(file),
                path,
            }),
            _ if out.items.is_empty() => {
                let why = format!("{path}: the reader restored nothing");
                found.problems.push(why);
            }
            _ => {}
        }
    }
    found
}

fn reasons(out: &drive_recover::outcome::Outcomes) -> Vec<String> {
    let all = out.sorted().into_iter();
    all.map(|(o, why)| format!("{}: {why}", o.name())).collect()
}

/// The newest files, and others spread over the vault, that are small enough
/// together. A file that the kit does not open is a problem of its own.
fn choose<'a>(
    o: &Opened,
    files: &mut [&'a Node],
    seed: u64,
    problems: &mut Vec<String>,
) -> Vec<(&'a Node, u64)> {
    files.sort_by_key(|n| {
        let v = n.current_version().expect("filtered");
        (std::cmp::Reverse(v.revision), n.id)
    });
    let newest = NEWEST.min(files.len());
    let rest = files.len() - newest;
    // Other files at each drill, from every part of the list.
    let step = rest.div_ceil(LOOKS).max(1);
    let spread = (0..rest.div_ceil(step)).map(|i| (i * step + seed as usize % step) % rest);
    let mut spread: Vec<usize> = spread.collect();
    let turn = seed as usize % spread.len().max(1);
    spread.rotate_left(turn);
    let order = (0..newest).chain(spread.into_iter().map(|i| newest + i));

    let (mut chosen, mut bytes) = (Vec::new(), 0);
    let mut smallest: Option<(&Node, u64)> = None;
    for i in order {
        if chosen.len() == FILES || problems.len() >= REASONS {
            break;
        }
        let node = files[i];
        let path = o.catalog.display_path(node.id);
        if o.catalog.lookup(&path) != Some(node.id) {
            continue; // Its name does not name it alone.
        }
        let version = node.current_version().expect("filtered");
        let secret = o
            .archive
            .version_manifest(version, &o.history)
            .and_then(|m| {
                let key = o.archive.version_key(m, &o.keyring)?;
                m.manifest.open_secret(&key)
            });
        let size = match secret {
            Ok(s) => s.size,
            Err(e) => {
                problems.push(format!("{path}: {}", e.message));
                continue;
            }
        };
        if smallest.is_none_or(|(_, s)| size < s) {
            smallest = Some((node, size));
        }
        if bytes + size <= BYTES {
            bytes += size;
            chosen.push((node, size));
        }
    }
    if chosen.is_empty() {
        chosen.extend(smallest);
    }
    chosen
}

// -- The daemon ----------------------------------------------------------------------

/// Removes what a drill left. Nobody else writes there.
pub(crate) fn clean(folder: &Path) -> Result<(), String> {
    match fs::remove_dir_all(folder) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {e}", folder.display()))
        }
        _ => Ok(()),
    }
}

/// Compares one restored file with the version that this device verified.
fn compare(s: &Session, f: &Sampled, folder: &Path, run: &Run) -> Result<u64, String> {
    let wrong = |why: &str| Err(format!("{}: {why}", f.path));
    let Some(node) = Id::parse_hex(&f.node)
        .ok()
        .and_then(|id| s.catalog.node(id))
    else {
        return wrong("this computer does not know this file");
    };
    let Some(v) = node
        .versions
        .iter()
        .find(|v| v.version_id.hex() == f.version)
    else {
        return wrong("this computer does not know this version of the file");
    };
    let (secret, _) = version_secret(s, &v.manifest_digest, v.revision)
        .map_err(|why| format!("{}: this computer cannot compare it: {why}", f.path))?;
    let mut file = fs::File::open(folder.join(&f.file))
        .map_err(|e| format!("{}: the restored file does not open: {e}", f.path))?;
    let (mut hash, mut size) = (blake3::Hasher::new(), 0u64);
    let mut part = vec![0; 1 << 20];
    loop {
        let n = file
            .read(&mut part)
            .map_err(|e| format!("{}: {e}", f.path))?;
        if n == 0 || run.stopped() {
            break;
        }
        hash.update(&part[..n]);
        size += n as u64;
    }
    if size != secret.size || *hash.finalize().as_bytes() != secret.file_digest.0 {
        return wrong("the restored file is not the one that this computer verified");
    }
    Ok(size)
}

impl Daemon {
    /// Begins a drill with this kit, through the read path of this name, or
    /// through the only one.
    pub fn drill_start(
        self: &Arc<Self>,
        kit: &Path,
        passphrase: Option<SecretString>,
        name: Option<&str>,
    ) -> Result<Value, String> {
        let paths = self.read_keys(|k| Ok(k.contents.access_paths.clone()))?;
        let (name, path) = match name {
            Some(n) => paths.get_key_value(n).ok_or(format!("no read path {n}"))?,
            None if paths.len() > 1 => {
                let all: Vec<&str> = paths.keys().map(String::as_str).collect();
                return Err(format!(
                    "name the read path for the drill: {}",
                    all.join(", ")
                ));
            }
            None => paths.first_key_value().ok_or(
                "a drill reads the storage without the service, and this computer has no read \
                 path for that; add one with drive access add",
            )?,
        };
        let (kit, _) = read_kit(kit, passphrase)?;
        let kit = Zeroizing::new(kit.render(None, None));
        let run = Arc::new(Run::default());
        {
            let mut r = self.drill.lock().expect("drill");
            if r.0.is_some() {
                return Err("a recovery drill runs already".into());
            }
            r.0 = Some(run.clone());
        }
        struct Ended(Arc<Daemon>, Arc<Run>);
        impl Drop for Ended {
            fn drop(&mut self) {
                self.1.end();
                let _ = clean(&self.0.paths.drill());
                self.0.drill.lock().expect("drill").0 = None;
            }
        }
        let ended = Ended(self.clone(), run);
        let (name, path) = (name.clone(), path.clone());
        std::thread::spawn(move || {
            let Ended(me, run) = &ended;
            let drill = me.drill(run, &name, path, &kit);
            // One that was stopped says nothing about recovery.
            if run.stopped() {
                return;
            }
            let kept = me.change_keys(|k, _| {
                k.contents.drill = Some(drill);
                Ok(())
            });
            if let Err(e) = kept {
                eprintln!("the result of the recovery drill was not saved: {e}");
            }
        });
        Ok(self.drill_status())
    }

    /// The drill that runs, and the last one that ended.
    pub fn drill_status(&self) -> Value {
        let last = self.read_keys(|k| Ok(k.contents.drill.clone()));
        let running = self.drill.lock().expect("drill").0.clone();
        let (files, files_done, bytes, bytes_done) = running
            .as_ref()
            .map_or((0, 0, 0, 0), |r| *r.amounts.lock().expect("amounts"));
        json!({
            "running": running.is_some(),
            "files": files, "filesDone": files_done, "bytes": bytes, "bytesDone": bytes_done,
            "last": last.ok().flatten(),
        })
    }

    /// Ends a drill that runs and removes what it restored. The last result
    /// stays. A lock does the same.
    pub fn drill_stop(&self) -> Value {
        let run = self.drill.lock().expect("drill").0.clone();
        if let Some(run) = &run {
            run.end();
            if let Err(e) = clean(&self.paths.drill()) {
                eprintln!("the files of the recovery drill: {e}");
            }
        }
        json!({ "stopped": run.is_some() })
    }

    fn drill(&self, run: &Run, name: &str, path: AccessPath, kit: &str) -> Drill {
        let began = Instant::now();
        let folder = self.paths.drill();
        let mut drill = Drill {
            at: 0,
            seconds: 0,
            passed: false,
            path: name.into(),
            files: 0,
            bytes: 0,
            vault_files: 0,
            root_head: 0,
            head: 0,
            problems: Vec::new(),
        };
        if let Err(why) = self.drill_into(run, path, kit, &folder, &mut drill) {
            drill.problems.push(why);
        }
        if let Err(why) = clean(&folder).or_else(|_| clean(&folder)) {
            let why = format!("the restored sample could not be removed: {why}");
            drill.problems.push(why);
        }
        drill.passed = drill.problems.is_empty() && drill.files > 0;
        let more = drill.problems.len().saturating_sub(REASONS);
        if more > 0 {
            drill.problems.truncate(REASONS);
            drill.problems.push(format!("and {more} more"));
        }
        drill.at = drive_client::system_clock();
        drill.seconds = began.elapsed().as_secs();
        drill
    }

    fn drill_into(
        &self,
        run: &Run,
        path: AccessPath,
        kit: &str,
        folder: &Path,
        drill: &mut Drill,
    ) -> Result<(), String> {
        let s = self.for_comparison()?;
        let (head, digest) = s.head();
        drill.head = head;
        clean(folder)?;
        {
            use std::os::unix::fs::DirBuilderExt;
            let made = fs::DirBuilder::new().mode(0o700).create(folder);
            made.map_err(|e| format!("{}: {e}", folder.display()))?;
        }
        let ask = Ask {
            path,
            kit: kit.into(),
            into: folder.into(),
            head,
            seed: drive_client::system_clock(),
        };
        let found = read_alone(run, &ask)?;
        if run.stopped() {
            return Ok(());
        }
        // Only a test sets it: the files are there until its file is gone.
        if let Some(file) = crate::hook!("DRIVE_TEST_DRILL_HOLD") {
            while Path::new(&file).exists() && !run.stopped() {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        drill.vault_files = found.vault_files;
        drill.root_head = found.root_head;
        if found.vault.is_empty() {
            // It did not open, and says why.
            drill.problems = found.problems;
            return Ok(());
        }
        if found.vault != s.state.vault().hex() {
            return Err("the kit and the storage belong to another vault".into());
        }
        drill.problems = found.problems;
        // The history there is the one that this device verified, or its
        // beginning when the copy is behind.
        let known = |number: u64| {
            let mut chain = s.history.chain.iter().map(|&i| &s.history.nodes[i]);
            chain.find(|n| n.number == number).map(|n| n.digest.hex())
        };
        let same = if found.root_head > head {
            found.at_head.as_deref() == Some(digest.hex().as_str())
        } else {
            known(found.root_head).as_deref() == Some(found.root_digest.as_str())
        };
        if !same {
            drill.problems.push(format!(
                "the history in this storage is not the one that this computer verified: they \
                 differ at revision {}",
                found.root_head.min(head)
            ));
        }
        for f in &found.sample {
            match compare(&s, f, folder, run) {
                Ok(size) => {
                    drill.files += 1;
                    drill.bytes += size;
                }
                Err(why) => drill.problems.push(why),
            }
        }
        Ok(())
    }
}

/// Runs the reading process to its end.
fn read_alone(run: &Run, ask: &Ask) -> Result<Found, String> {
    let request = Zeroizing::new(serde_json::to_vec(ask).expect("JSON of a request"));
    let (input, output, errors) = {
        let mut place = run.child.lock().expect("child");
        if run.stopped() {
            return Ok(Found::default());
        }
        let mut child = reader_process("read-sample")
            .stdout(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("the reader did not start: {e}"))?;
        let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        *place = Some(child);
        pipes
    };
    // What it says while it reads never fills the pipe.
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = errors.expect("a pipe").read_to_string(&mut text);
        text
    });
    let _ = input.expect("a pipe").write_all(&request);
    let mut found = None;
    for line in BufReader::new(output.expect("a pipe")).lines() {
        match line.ok().and_then(|l| serde_json::from_str(&l).ok()) {
            Some(Line::Progress(files, done, bytes, bytes_done)) => {
                *run.amounts.lock().expect("amounts") = (files, done, bytes, bytes_done);
            }
            Some(Line::Found(f)) => found = Some(f),
            None => {}
        }
    }
    let child = run.child.lock().expect("child").take();
    if let Some(mut child) = child {
        let _ = child.wait();
    }
    let said = errors.join().unwrap_or_default();
    if run.stopped() {
        return Ok(Found::default());
    }
    found.ok_or_else(|| {
        let why = said.lines().last().unwrap_or("it gave no answer");
        format!("the reader ended early: {why}")
    })
}
