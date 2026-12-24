//! drive: the command-line client of the daemon. It talks only to the
//! daemon, except `drive daemon`, which runs it.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use drive_daemon::paths::Paths;
use drive_daemon::{daemon, ipc};
use serde_json::{json, Value};

#[derive(Parser)]
#[command(version, about = "The drive: control the daemon")]
struct Cli {
    /// Print JSON lines instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the daemon in the foreground.
    Daemon {
        /// Also take processing jobs while idle, as a headless client does.
        #[arg(long)]
        worker: bool,
    },
    /// Show the state of the daemon, the vault and the jobs.
    Status,
    /// Sign in to the account of a service with the system browser. It
    /// identifies the account and never unlocks a vault.
    SignIn {
        #[arg(long)]
        service: String,
        /// Print the address instead of opening it.
        #[arg(long)]
        no_browser: bool,
    },
    /// End the account session on this computer. The keys stay protected.
    SignOut,
    /// List the vaults that this computer set aside.
    Vaults,
    /// Set the vault of this computer aside, to use another server. Nothing
    /// is deleted, and unfinished transfers go on when it comes back.
    SetAside,
    /// Go back to a vault that was set aside; the present one is set aside
    /// in the same way.
    UseVault {
        /// As `drive vaults` shows it, or its beginning.
        id: String,
    },
    /// Create a vault through the service and export its recovery kit.
    CreateVault {
        #[arg(long)]
        service: String,
        /// A file with an account session, for scripts. Without it, the
        /// session of `drive sign-in`.
        #[arg(long)]
        token_file: Option<PathBuf>,
        #[arg(long, default_value = "desktop")]
        label: String,
        /// The file that holds the local unlock passphrase.
        #[arg(long)]
        passphrase_file: PathBuf,
        /// Where to export the recovery kit; keep it apart from this device.
        #[arg(long)]
        kit_out: PathBuf,
        /// Unlock with the keyring of the desktop session from now on.
        #[arg(long)]
        keyring: bool,
    },
    /// Test a saved recovery kit: it must restore a probe from storage by
    /// itself. Until then recovery is not ready.
    TestKit {
        kit: PathBuf,
        /// The file that holds the passphrase of a protected kit.
        #[arg(long)]
        kit_passphrase_file: Option<PathBuf>,
    },
    /// On an owner device: replace the recovery key, also when no kit is
    /// left. Without a step it shows the keys and what is still to do.
    RecoveryKey {
        #[command(subcommand)]
        step: Option<RecoveryKeyCommand>,
    },
    /// Show what there is to decide when the history of the vault forks or
    /// lost its end. With --keep, sign the decision on an owner device.
    History {
        /// The digest of the end that stays, as shown.
        #[arg(long, requires = "confirm")]
        keep: Option<String>,
        /// The words that confirm it, as shown, such as "abandon 12".
        #[arg(long)]
        confirm: Option<String>,
        /// An end that only another device saw: its revision and digest, as
        /// that device shows them under `last`.
        #[arg(long, num_args = 2, value_names = ["REVISION", "DIGEST"])]
        lost: Option<Vec<String>>,
    },
    /// Ask an owner device to make this device an owner device too.
    BecomeOwner,
    /// Make a new kit file from a saved one, with the present storage
    /// locations. The key is the same and the old file keeps working.
    RefreshKit {
        kit: PathBuf,
        /// The new file; nothing is overwritten.
        #[arg(long)]
        out: PathBuf,
        /// The file that holds the passphrase of a protected kit.
        #[arg(long)]
        kit_passphrase_file: Option<PathBuf>,
    },
    /// Unlock the device keys.
    Unlock {
        /// With the keyring of the desktop session.
        #[arg(long, conflicts_with = "passphrase_file")]
        keyring: bool,
        #[arg(long)]
        passphrase_file: Option<PathBuf>,
    },
    /// Let the keyring of the desktop session unlock this computer, or stop
    /// that. The unlock passphrase always works.
    Keyring {
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Lock the device keys.
    Lock,
    /// Queue the upload of a file into a vault folder.
    Upload {
        source: PathBuf,
        #[arg(default_value = "/")]
        dest: String,
        /// Wait until the job ends.
        #[arg(long)]
        wait: bool,
    },
    /// Queue the download of a vault file, or of everything in a vault
    /// folder, into a local folder.
    Download {
        path: String,
        #[arg(default_value = ".")]
        dest: PathBuf,
        /// The version of a file committed at this revision, instead of the
        /// current one.
        #[arg(long)]
        version: Option<u64>,
        #[arg(long)]
        wait: bool,
    },
    /// Show or change the limits of all transfers on this computer.
    Limit {
        /// The most to send, such as 500K or 2M per second; none removes it.
        #[arg(long)]
        upload: Option<String>,
        /// The most to receive.
        #[arg(long)]
        download: Option<String>,
        /// Segments in transfer at once.
        #[arg(long)]
        workers: Option<u64>,
    },
    /// Change which waiting or running job goes first.
    Priority {
        job: i64,
        #[arg(value_parser = ["high", "normal", "low"])]
        level: String,
    },
    /// On a new device: ask to join the vault of the account. It shows the
    /// code to type on an owner device.
    Pair {
        #[arg(long)]
        service: String,
        #[arg(long)]
        token_file: Option<PathBuf>,
        #[arg(long, default_value = "new device")]
        label: String,
        #[arg(long)]
        passphrase_file: PathBuf,
        /// read, or read,contribute.
        #[arg(long, default_value = "read,contribute")]
        capabilities: String,
        /// Unlock with the keyring of the desktop session from now on.
        #[arg(long)]
        keyring: bool,
    },
    /// On a new device: wait for the decision of the owner device.
    PairWait {
        #[arg(long, default_value_t = 600)]
        timeout: u64,
    },
    /// On an owner device: list the pending pairing requests.
    Pairings,
    /// On an owner device: approve a request with the code that the new
    /// device shows.
    Approve {
        request: String,
        #[arg(long)]
        code: String,
        #[arg(long)]
        label: String,
        /// The capabilities to give; the default is what the device asked,
        /// except to be an owner device. Give `owner` for that.
        #[arg(long)]
        capabilities: Option<String>,
    },
    /// On an owner device: reject a request.
    Reject { request: String },
    /// List the devices of the vault.
    Devices,
    /// On an owner device: revoke a device.
    Revoke { device: String },
    /// Write a derivative of a file's current version, such as its
    /// thumbnail, after checking who made it; says pending when there is
    /// none to show.
    Preview {
        path: String,
        #[arg(long, default_value = "thumbnail")]
        role: String,
        #[arg(long)]
        out: PathBuf,
    },
    /// Serve the verified plaintext of a file to a player on this machine,
    /// at a loopback address with a random token, with seeking; every byte
    /// is authenticated before it is served. Plays the smaller streaming
    /// copy when there is one. Stops on lock or with --stop.
    Play {
        path: Option<String>,
        /// Play the original also when a streaming copy exists.
        #[arg(long)]
        original: bool,
        #[arg(long)]
        stop: bool,
    },
    /// Make the missing previews of the pictures and videos in a folder on
    /// this computer, and the streaming copies of the videos, while no
    /// transfer runs. It downloads what is not here. Run it again to see how
    /// far it is.
    #[command(alias = "streaming-copies")]
    MakePreviews {
        #[arg(default_value = "/")]
        path: String,
    },
    /// Give a job that waits for you another folder or name, and let it go
    /// on with what is transferred already.
    Redirect {
        job: i64,
        /// The vault folder of an upload, the local folder of a download.
        #[arg(long)]
        to: Option<PathBuf>,
        #[arg(long)]
        name: Option<String>,
    },
    /// Search names and paths on this device; the query never leaves it.
    Search {
        #[arg(required = true)]
        terms: Vec<String>,
        /// Include the trash.
        #[arg(long)]
        trash: bool,
    },
    /// List a vault folder at the verified head.
    Ls {
        #[arg(default_value = "/")]
        path: String,
    },
    /// Create a vault folder.
    Mkdir { path: String },
    /// Rename a vault file or folder.
    Rename { path: String, name: String },
    /// Move a vault file or folder into another folder.
    Mv { path: String, folder: String },
    /// Move a vault file or folder to the trash.
    Trash { path: String },
    /// Restore a file or folder from the trash, by its former path.
    Untrash { path: String },
    /// On an owner device: purge a file or folder of the trash with its whole
    /// history, or one retained version, from the vault. This cannot be undone; copies
    /// on independent backups stay until their own retention ends.
    Purge {
        path: String,
        /// Purge only the version committed at this revision.
        #[arg(long)]
        version: Option<u64>,
        /// Purge the item that is in use at this path, not one in the trash.
        #[arg(long)]
        live: bool,
        /// Confirm that the history is removed.
        #[arg(long)]
        yes: bool,
    },
    /// On an owner device: deletion plans for the objects that only purged
    /// versions use. Every plan runs as a dry run first and executes only
    /// after the deletion grace.
    #[command(subcommand)]
    Gc(GcCommand),
    /// On an owner device: write a signed snapshot of the namespace at the
    /// head, and a head checkpoint, to every recovery root.
    Snapshot,
    /// The independent read paths to recovery roots, which never go
    /// through the service, and their checks.
    #[command(subcommand)]
    Access(AccessCommand),
    /// List the jobs that go on and the last ones that ended.
    Jobs {
        /// Take the jobs that ended off the list.
        #[arg(long)]
        clear: bool,
    },
    /// Queue a job again that failed, or whose source file changed.
    Restart { job: i64 },
    /// Read a file from the vault and check every byte of it.
    Verify {
        path: String,
        /// The version committed at this revision, instead of the current one.
        #[arg(long)]
        version: Option<u64>,
    },
    /// Change the passphrase that unlocks this computer.
    ChangePassphrase {
        /// The file that holds the present passphrase.
        #[arg(long)]
        passphrase_file: PathBuf,
        /// The file that holds the new one.
        #[arg(long)]
        new_passphrase_file: PathBuf,
    },
    /// Pause a job, or all jobs.
    Pause { job: Option<i64> },
    /// Resume a job, or all jobs.
    Resume { job: Option<i64> },
    /// Cancel a job before its signature.
    Cancel { job: i64 },
    /// Wait until a job ends. Exit status: 0 complete, 3 failed, 4
    /// canceled, 5 blocked.
    Wait {
        job: i64,
        /// Give up after this many seconds.
        #[arg(long)]
        timeout: Option<u64>,
    },
}

fn read_secret(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path)
        .map(|s| s.trim_end_matches(['\n', '\r']).to_string())
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn wait(paths: &Paths, job: i64, timeout: Option<u64>, json_out: bool) -> Result<ExitCode, String> {
    let deadline = timeout.map(|t| std::time::Instant::now() + Duration::from_secs(t));
    loop {
        let j = ipc::call(paths, json!({"op": "job", "job": job}))?;
        let state = j["state"].as_str().unwrap_or("").to_string();
        let code = match state.as_str() {
            "complete" => Some(0),
            "failed" => Some(3),
            "canceled" => Some(4),
            "blocked" => Some(5),
            _ => None,
        };
        if let Some(code) = code {
            if json_out {
                println!("{j}");
            } else {
                println!("job {job}: {state}{}", reason(&j));
            }
            return Ok(ExitCode::from(code));
        }
        if deadline.is_some_and(|d| std::time::Instant::now() > d) {
            return Err(format!("job {job} is still {state}"));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Bytes per second from text such as 500K, 2M or 1.5M; none is no limit.
fn rate(text: &str) -> Result<Option<u64>, String> {
    if text == "none" {
        return Ok(None);
    }
    let (n, unit) = match text.char_indices().last() {
        Some((i, 'K' | 'k')) => (&text[..i], 1u64 << 10),
        Some((i, 'M' | 'm')) => (&text[..i], 1 << 20),
        Some((i, 'G' | 'g')) => (&text[..i], 1 << 30),
        _ => (text, 1),
    };
    n.parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.)
        .map(|n| Some((n * unit as f64) as u64))
        .ok_or_else(|| format!("{text} is not a rate such as 500K, 2M or none"))
}

fn absolute_file(file: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
    file.map(|f| std::fs::canonicalize(&f).map_err(|e| format!("{}: {e}", f.display())))
        .transpose()
}

/// Signs in through the system browser and waits for the outcome.
fn sign_in(
    paths: &Paths,
    service: &str,
    no_browser: bool,
    json_out: bool,
) -> Result<ExitCode, String> {
    let r = ipc::call(paths, json!({"op": "sign-in", "service": service}))?;
    let url = r["url"].as_str().unwrap_or("").to_string();
    let opened = !no_browser
        && std::process::Command::new("xdg-open")
            .arg(&url)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
    if json_out {
        println!("{r}");
    } else if opened {
        println!("Sign in with the browser window that opened.");
    } else {
        println!("Open this address in a browser on this computer:\n{url}");
    }
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let a = ipc::call(paths, json!({"op": "status"}))?["account"].take();
        if a["waiting"] == true {
            continue;
        }
        return match a["error"].as_str() {
            Some(e) => Err(e.to_string()),
            None => {
                print(&a, json_out);
                Ok(ExitCode::SUCCESS)
            }
        };
    }
}

#[derive(Subcommand)]
enum RecoveryKeyCommand {
    /// Make a new key and write its kit. Nothing else changes yet.
    Begin {
        /// The new kit file; nothing is overwritten.
        #[arg(long)]
        out: PathBuf,
        /// The file that holds a passphrase to protect the kit with.
        #[arg(long)]
        kit_passphrase_file: Option<PathBuf>,
    },
    /// Open the saved new kit, make it cover all files, and retire the old
    /// key. Run it again when it was interrupted.
    Finish {
        kit: PathBuf,
        #[arg(long)]
        kit_passphrase_file: Option<PathBuf>,
    },
    /// Give up a new key that is not in use yet.
    Cancel,
}

fn capability_bits(text: &str) -> Result<u64, String> {
    use drive_archive::model::caps;
    let mut bits = 0;
    for c in text.split(',').map(str::trim).filter(|c| !c.is_empty()) {
        bits |= match c {
            "read" => caps::READ,
            "contribute" => caps::CONTRIBUTE,
            "derive" => caps::DERIVE,
            "verify" => caps::VERIFY,
            "owner" => caps::ALL,
            other => return Err(format!("unknown capability {other}")),
        };
    }
    Ok(bits)
}

fn reason(j: &Value) -> String {
    match j["reason"].as_str() {
        Some(r) if !r.is_empty() => format!(": {r}"),
        _ => String::new(),
    }
}

fn print(v: &Value, json_out: bool) {
    if json_out {
        println!("{v}");
        return;
    }
    if let Some(jobs) = v["jobs"].as_array() {
        for j in jobs {
            println!(
                "{:>4}  {:<17} {}  {}/{} bytes{}",
                j["job"],
                j["state"].as_str().unwrap_or(""),
                j["name"].as_str().unwrap_or("(locked)"),
                j["confirmedBytes"],
                j["size"],
                reason(j)
            );
        }
        return;
    }
    let mut map = v.as_object().cloned().unwrap_or_default();
    map.remove("ok");
    for (k, val) in map {
        println!(
            "{k}: {}",
            val.as_str().map(str::to_string).unwrap_or(val.to_string())
        );
    }
}

/// Switches and waits until the daemon answers again.
fn switched(paths: &Paths, to: Value) -> Result<Value, String> {
    ipc::call(paths, json!({"op": "switch-vault", "to": to}))?;
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if let Ok(s) = ipc::call(paths, json!({"op": "status"})) {
            return Ok(
                json!({"vault": s["vault"], "service": s["service"], "locked": s["locked"]}),
            );
        }
    }
    Err("the daemon did not start again".into())
}

fn run(cli: Cli) -> Result<ExitCode, String> {
    let paths = Paths::from_env()?;
    let out = |v: Value| {
        print(&v, cli.json);
        Ok(ExitCode::SUCCESS)
    };
    match cli.command {
        Command::Daemon { worker } => {
            // After a panic a lock can stay poisoned, and nothing would be
            // answered any more. Every job goes on after a new start.
            let say = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                say(info);
                std::process::exit(70);
            }));
            let d = daemon::Daemon::open(paths)?;
            d.worker.store(worker, std::sync::atomic::Ordering::Relaxed);
            let s = d.clone();
            std::thread::spawn(move || s.run_scheduler());
            let k = d.clone();
            std::thread::spawn(move || k.follow_keyring());
            ipc::serve(d)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Status => out(ipc::call(&paths, json!({"op": "status"}))?),
        Command::CreateVault {
            service,
            token_file,
            label,
            passphrase_file,
            kit_out,
            keyring,
        } => out(ipc::call(
            &paths,
            json!({"op": "create-vault", "service": service,
                   "tokenFile": absolute_file(token_file)?,
                   "label": label, "passphrase": read_secret(&passphrase_file)?,
                   "keyring": keyring,
                   "kitOut": std::path::absolute(&kit_out).map_err(|e| e.to_string())?}),
        )?),
        Command::SignIn {
            service,
            no_browser,
        } => sign_in(&paths, &service, no_browser, cli.json),
        Command::SignOut => out(ipc::call(&paths, json!({"op": "sign-out"}))?),
        Command::Vaults => out(ipc::call(&paths, json!({"op": "vaults"}))?),
        Command::SetAside => out(switched(&paths, Value::Null)?),
        Command::UseVault { id } => {
            let r = ipc::call(&paths, json!({"op": "vaults"}))?;
            let fits: Vec<&str> = r["vaults"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v["id"].as_str())
                .filter(|v| v.starts_with(&id))
                .collect();
            match fits[..] {
                [one] => out(switched(&paths, json!(one))?),
                [] => Err("no vault set aside starts like that; see `drive vaults`".into()),
                _ => Err("several vaults start like that; give more of it".into()),
            }
        }
        Command::TestKit {
            kit,
            kit_passphrase_file,
        } => {
            let kit = std::path::absolute(&kit).map_err(|e| e.to_string())?;
            let pass = match kit_passphrase_file {
                Some(f) => Some(
                    std::fs::read_to_string(&f)
                        .map_err(|e| format!("{}: {e}", f.display()))?
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_string(),
                ),
                None => None,
            };
            out(ipc::call(
                &paths,
                json!({"op": "test-kit", "path": kit, "passphrase": pass}),
            )?)
        }
        Command::History {
            keep: None,
            lost: None,
            ..
        } => out(ipc::call(&paths, json!({"op": "history"}))?),
        Command::History {
            keep,
            confirm,
            lost,
        } => {
            let lost = match lost {
                Some(l) => json!({
                    "revision": l[0].parse::<u64>().map_err(|_| "the revision is a number")?,
                    "digest": l[1],
                }),
                None => Value::Null,
            };
            out(ipc::call(
                &paths,
                json!({"op": "history-resolve", "keep": keep.ok_or("give --keep")?,
                       "confirm": confirm.unwrap_or_default(), "lost": lost}),
            )?)
        }
        Command::RecoveryKey { step } => {
            let absolute = |p: &PathBuf| std::path::absolute(p).map_err(|e| e.to_string());
            let pass = |f: Option<PathBuf>| f.map(|f| read_secret(&f)).transpose();
            out(ipc::call(
                &paths,
                match step {
                    None => json!({"op": "recovery-key"}),
                    Some(RecoveryKeyCommand::Begin {
                        out,
                        kit_passphrase_file,
                    }) => json!({"op": "recovery-key-begin", "out": absolute(&out)?,
                                 "passphrase": pass(kit_passphrase_file)?}),
                    Some(RecoveryKeyCommand::Finish {
                        kit,
                        kit_passphrase_file,
                    }) => json!({"op": "recovery-key-finish", "path": absolute(&kit)?,
                                 "passphrase": pass(kit_passphrase_file)?}),
                    Some(RecoveryKeyCommand::Cancel) => json!({"op": "recovery-key-cancel"}),
                },
            )?)
        }
        Command::BecomeOwner => {
            let r = ipc::call(&paths, json!({"op": "ask-owner"}))?;
            eprintln!(
                "On an owner device, approve this request as an owner device with the code {}",
                r["code"].as_str().unwrap_or("")
            );
            loop {
                let s = ipc::call(
                    &paths,
                    json!({"op": "owner-status", "request": r["request"]}),
                )?;
                match s["state"].as_str() {
                    Some("pending") => std::thread::sleep(std::time::Duration::from_secs(2)),
                    Some("owner") => return out(s),
                    other => return Err(format!("the request is {}", other.unwrap_or("gone"))),
                }
            }
        }
        Command::RefreshKit {
            kit,
            out: to,
            kit_passphrase_file,
        } => {
            let absolute = |p: &PathBuf| std::path::absolute(p).map_err(|e| e.to_string());
            let pass = match kit_passphrase_file {
                Some(f) => Some(read_secret(&f)?),
                None => None,
            };
            out(ipc::call(
                &paths,
                json!({"op": "refresh-kit", "path": absolute(&kit)?, "out": absolute(&to)?,
                       "passphrase": pass}),
            )?)
        }
        Command::Unlock {
            passphrase_file,
            keyring,
        } => {
            let request = match passphrase_file {
                _ if keyring => json!({"op": "unlock-keyring"}),
                Some(f) => json!({"op": "unlock", "passphrase": read_secret(&f)?}),
                None => return Err("give --passphrase-file or --keyring".into()),
            };
            out(ipc::call(&paths, request)?)
        }
        Command::Keyring { state } => out(ipc::call(
            &paths,
            json!({"op": "keyring", "on": state == "on"}),
        )?),
        Command::Lock => out(ipc::call(&paths, json!({"op": "lock"}))?),
        Command::Upload {
            source,
            dest,
            wait: w,
        } => {
            let source = std::path::absolute(&source).map_err(|e| e.to_string())?;
            let r = ipc::call(
                &paths,
                json!({"op": "upload", "source": source, "dest": dest}),
            )?;
            let job = r["job"].as_i64().ok_or("no job")?;
            if w {
                wait(&paths, job, None, cli.json)
            } else {
                out(r)
            }
        }
        Command::Download {
            path,
            dest,
            version,
            wait: w,
        } => {
            let dest = std::path::absolute(&dest).map_err(|e| e.to_string())?;
            let r = ipc::call(
                &paths,
                json!({"op": "download", "path": path, "dest": dest, "version": version}),
            )?;
            if !w {
                return out(r);
            }
            if let Some(job) = r["job"].as_i64() {
                return wait(&paths, job, None, cli.json);
            }
            let mut last = ExitCode::SUCCESS;
            for job in r["jobs"].as_array().into_iter().flatten() {
                let code = wait(&paths, job.as_i64().ok_or("no job")?, None, cli.json)?;
                if code != ExitCode::SUCCESS {
                    last = code;
                }
            }
            Ok(last)
        }
        Command::Limit {
            upload,
            download,
            workers,
        } => {
            let mut r = json!({"op": "limits"});
            for (name, v) in [("upload", upload), ("download", download)] {
                if let Some(v) = v {
                    r[name] = json!(rate(&v)?);
                }
            }
            if let Some(n) = workers {
                r["workers"] = json!(n);
            }
            out(ipc::call(&paths, r)?["limits"].take())
        }
        Command::Priority { job, level } => {
            let priority = match level.as_str() {
                "high" => 1,
                "low" => -1,
                _ => 0,
            };
            out(ipc::call(
                &paths,
                json!({"op": "priority", "job": job, "priority": priority}),
            )?)
        }
        Command::Pair {
            service,
            token_file,
            label,
            passphrase_file,
            capabilities,
            keyring,
        } => out(ipc::call(
            &paths,
            json!({"op": "pair", "service": service,
                   "tokenFile": absolute_file(token_file)?,
                   "label": label, "passphrase": read_secret(&passphrase_file)?,
                   "keyring": keyring,
                   "capabilities": capability_bits(&capabilities)?}),
        )?),
        Command::PairWait { timeout } => {
            let deadline = std::time::Instant::now() + Duration::from_secs(timeout);
            loop {
                let r = ipc::call(&paths, json!({"op": "pair-status"}))?;
                match r["state"].as_str() {
                    Some("pending") if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(300))
                    }
                    Some("paired") => return out(r),
                    _ => {
                        print(&r, cli.json);
                        return Ok(ExitCode::from(3));
                    }
                }
            }
        }
        Command::Pairings => out(ipc::call(&paths, json!({"op": "pairings"}))?),
        Command::Approve {
            request,
            code,
            label,
            capabilities,
        } => out(ipc::call(
            &paths,
            json!({"op": "approve", "request": request, "code": code, "label": label,
                   "capabilities": match capabilities { Some(c) => capability_bits(&c)?, None => 0 }}),
        )?),
        Command::Reject { request } => out(ipc::call(
            &paths,
            json!({"op": "reject", "request": request}),
        )?),
        Command::Devices => out(ipc::call(&paths, json!({"op": "devices"}))?),
        Command::Snapshot => out(ipc::call(&paths, json!({"op": "snapshot"}))?),
        Command::Purge {
            path,
            version,
            live,
            yes,
        } => {
            if !yes {
                return Err("a purge removes the version history and cannot be undone; \
                    independent backups keep their copies until their own retention ends. \
                    Confirm with --yes"
                    .into());
            }
            out(ipc::call(
                &paths,
                json!({"op": "purge", "path": path, "version": version, "live": live}),
            )?)
        }
        Command::Gc(g) => match g {
            GcCommand::Plan { expire_trash, yes } => out(ipc::call(
                &paths,
                json!({"op": "gc-plan", "expireTrash": expire_trash,
                       "preview": expire_trash && !yes}),
            )?),
            GcCommand::List => out(ipc::call(&paths, json!({"op": "gc-list"}))?),
            GcCommand::Cancel { plan } => {
                out(ipc::call(&paths, json!({"op": "gc-cancel", "plan": plan}))?)
            }
        },
        Command::Preview {
            path,
            role,
            out: file,
        } => {
            let file = std::path::absolute(&file).map_err(|e| e.to_string())?;
            out(ipc::call(
                &paths,
                json!({"op": "preview", "path": path, "role": role, "out": file}),
            )?)
        }
        Command::MakePreviews { path } => out(ipc::call(
            &paths,
            json!({"op": "make-previews", "path": path}),
        )?),
        Command::Redirect { job, to, name } => {
            // A folder on this computer is meant from where the person is.
            let kind = ipc::call(&paths, json!({"op": "job", "job": job}))?;
            let to = match to {
                Some(t) if kind["direction"] == "download" => {
                    Some(std::path::absolute(&t).map_err(|e| e.to_string())?)
                }
                t => t,
            };
            out(ipc::call(
                &paths,
                json!({"op": "redirect", "job": job, "to": to, "name": name}),
            )?)
        }
        Command::Play {
            path,
            original,
            stop,
        } => {
            if stop {
                out(ipc::call(&paths, json!({"op": "stop-playing"}))?)
            } else {
                let path = path.ok_or("give the file to play, or --stop")?;
                out(ipc::call(
                    &paths,
                    json!({"op": "play", "path": path, "original": original}),
                )?)
            }
        }
        Command::Search { terms, trash } => out(ipc::call(
            &paths,
            json!({"op": "search", "query": terms.join(" "), "trash": trash}),
        )?),
        Command::Ls { path } => out(ipc::call(&paths, json!({"op": "ls", "path": path}))?),
        Command::Mkdir { path } => out(ipc::call(
            &paths,
            json!({"op": "tree", "change": "mkdir", "path": path}),
        )?),
        Command::Rename { path, name } => out(ipc::call(
            &paths,
            json!({"op": "tree", "change": "rename", "path": path, "arg": name}),
        )?),
        Command::Mv { path, folder } => out(ipc::call(
            &paths,
            json!({"op": "tree", "change": "move", "path": path, "arg": folder}),
        )?),
        Command::Trash { path } => out(ipc::call(
            &paths,
            json!({"op": "tree", "change": "trash", "path": path}),
        )?),
        Command::Untrash { path } => out(ipc::call(
            &paths,
            json!({"op": "tree", "change": "untrash", "path": path}),
        )?),
        Command::Revoke { device } => out(ipc::call(
            &paths,
            json!({"op": "revoke", "device": device}),
        )?),
        Command::Access(a) => match a {
            AccessCommand::Add {
                name,
                source,
                endpoint,
                region,
                profile,
                virtual_hosted,
                target,
            } => {
                let mut req = json!({"op": "access-add", "name": name, "source": source,
                    "endpoint": endpoint, "region": region, "virtualHosted": virtual_hosted,
                    "target": target});
                if source.starts_with("s3://") {
                    let keys =
                        drive_recover::s3::profile_keys(profile.as_deref().unwrap_or("default"))
                            .map_err(|e| e.message)?;
                    req["accessKey"] = json!(keys.access_key);
                    req["secretKey"] = json!(keys.secret_key);
                }
                out(ipc::call(&paths, req)?)
            }
            AccessCommand::Remove { name } => out(ipc::call(
                &paths,
                json!({"op": "access-remove", "name": name}),
            )?),
            AccessCommand::List => out(ipc::call(&paths, json!({"op": "access-list"}))?),
            AccessCommand::Check { name } => {
                let r = ipc::call(&paths, json!({"op": "access-check", "name": name}))?;
                let failed = r["checks"]
                    .as_array()
                    .is_some_and(|c| c.iter().any(|c| c["lastCheck"]["passed"] != json!(true)));
                print(&r, cli.json);
                Ok(ExitCode::from(if failed { 3 } else { 0 }))
            }
        },
        Command::Jobs { clear: true } => out(ipc::call(&paths, json!({"op": "forget-jobs"}))?),
        Command::Jobs { clear: false } => out(ipc::call(&paths, json!({"op": "jobs"}))?),
        Command::Restart { job } => out(ipc::call(&paths, json!({"op": "restart", "job": job}))?),
        Command::Verify { path, version } => {
            let r = ipc::call(
                &paths,
                json!({"op": "verify", "path": path, "version": version}),
            )?;
            print(&r, cli.json);
            Ok(ExitCode::from(if r["verified"] == true { 0 } else { 3 }))
        }
        Command::ChangePassphrase {
            passphrase_file,
            new_passphrase_file,
        } => out(ipc::call(
            &paths,
            json!({"op": "change-passphrase", "passphrase": read_secret(&passphrase_file)?,
                   "newPassphrase": read_secret(&new_passphrase_file)?}),
        )?),
        Command::Pause { job } => out(ipc::call(&paths, json!({"op": "pause", "job": job}))?),
        Command::Resume { job } => out(ipc::call(&paths, json!({"op": "resume", "job": job}))?),
        Command::Cancel { job } => out(ipc::call(&paths, json!({"op": "cancel", "job": job}))?),
        Command::Wait { job, timeout } => wait(&paths, job, timeout, cli.json),
    }
}

#[derive(Subcommand)]
enum GcCommand {
    /// Compute, sign and submit a plan; prints its dry run.
    Plan {
        /// First purge what has been in trash longer than the trash period.
        /// Without --yes it only lists that and changes nothing.
        #[arg(long)]
        expire_trash: bool,
        /// Confirm that the history of the listed items is removed for good.
        #[arg(long)]
        yes: bool,
    },
    /// List the plans and whether deletion is halted.
    List,
    /// Cancel a pending or stale plan; a stale plan halts deletion until
    /// it is canceled.
    Cancel { plan: String },
}

#[derive(Subcommand)]
enum AccessCommand {
    /// Add a read path: a directory that holds a copy of a recovery root,
    /// or s3://bucket/prefix with read-only credentials from a profile of
    /// the local AWS-compatible credential file. The daemon keeps them in
    /// its keystore and never sends them to the service.
    Add {
        name: String,
        #[arg(long)]
        source: String,
        #[arg(long)]
        endpoint: Option<String>,
        #[arg(long)]
        region: Option<String>,
        /// The credential profile to copy into the keystore.
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        virtual_hosted: bool,
        /// The storage target of the service that this root copies, when
        /// its location does not show it.
        #[arg(long)]
        target: Option<String>,
    },
    /// Remove a read path.
    Remove { name: String },
    /// List the read paths and their last checks.
    List,
    /// Check one read path, or all: verify the history in the root, find
    /// the revision it covers and authenticate a sample of objects.
    Check { name: Option<String> },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json_out = cli.json;
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            if json_out {
                println!("{}", json!({"ok": false, "error": e}));
            } else {
                eprintln!("drive: {e}");
            }
            ExitCode::from(1)
        }
    }
}
