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
    Daemon,
    /// Show the state of the daemon, the vault and the jobs.
    Status,
    /// Create a vault through the service and export its recovery kit.
    CreateVault {
        #[arg(long)]
        service: String,
        /// The file that holds the account session token.
        #[arg(long)]
        token_file: PathBuf,
        #[arg(long, default_value = "desktop")]
        label: String,
        /// The file that holds the local unlock passphrase.
        #[arg(long)]
        passphrase_file: PathBuf,
        /// Where to export the recovery kit; keep it apart from this device.
        #[arg(long)]
        kit_out: PathBuf,
    },
    /// Unlock the device keys.
    Unlock {
        #[arg(long)]
        passphrase_file: PathBuf,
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
    /// Queue the download of the current version of a vault file into a
    /// local folder.
    Download {
        path: String,
        #[arg(default_value = ".")]
        dest: PathBuf,
        #[arg(long)]
        wait: bool,
    },
    /// On a new device: ask to join the vault of the account. It shows the
    /// code to type on an owner device.
    Pair {
        #[arg(long)]
        service: String,
        #[arg(long)]
        token_file: PathBuf,
        #[arg(long, default_value = "new device")]
        label: String,
        #[arg(long)]
        passphrase_file: PathBuf,
        /// read, or read,contribute.
        #[arg(long, default_value = "read,contribute")]
        capabilities: String,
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
        /// The capabilities to give; the default is what the device asked.
        #[arg(long)]
        capabilities: Option<String>,
    },
    /// On an owner device: reject a request.
    Reject { request: String },
    /// List the devices of the vault.
    Devices,
    /// On an owner device: revoke a device.
    Revoke { device: String },
    /// List the jobs.
    Jobs,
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

fn capability_bits(text: &str) -> Result<u64, String> {
    use drive_archive::model::caps;
    let mut bits = 0;
    for c in text.split(',').map(str::trim).filter(|c| !c.is_empty()) {
        bits |= match c {
            "read" => caps::READ,
            "contribute" => caps::CONTRIBUTE,
            "derive" => caps::DERIVE,
            "verify" => caps::VERIFY,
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

fn run(cli: Cli) -> Result<ExitCode, String> {
    let paths = Paths::from_env()?;
    let out = |v: Value| {
        print(&v, cli.json);
        Ok(ExitCode::SUCCESS)
    };
    match cli.command {
        Command::Daemon => {
            let d = daemon::Daemon::open(paths)?;
            let s = d.clone();
            std::thread::spawn(move || s.run_scheduler());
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
        } => out(ipc::call(
            &paths,
            json!({"op": "create-vault", "service": service,
                   "tokenFile": std::fs::canonicalize(&token_file).map_err(|e| format!("{}: {e}", token_file.display()))?,
                   "label": label, "passphrase": read_secret(&passphrase_file)?,
                   "kitOut": std::path::absolute(&kit_out).map_err(|e| e.to_string())?}),
        )?),
        Command::Unlock { passphrase_file } => out(ipc::call(
            &paths,
            json!({"op": "unlock", "passphrase": read_secret(&passphrase_file)?}),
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
            wait: w,
        } => {
            let dest = std::path::absolute(&dest).map_err(|e| e.to_string())?;
            let r = ipc::call(
                &paths,
                json!({"op": "download", "path": path, "dest": dest}),
            )?;
            let job = r["job"].as_i64().ok_or("no job")?;
            if w {
                wait(&paths, job, None, cli.json)
            } else {
                out(r)
            }
        }
        Command::Pair {
            service,
            token_file,
            label,
            passphrase_file,
            capabilities,
        } => out(ipc::call(
            &paths,
            json!({"op": "pair", "service": service,
                   "tokenFile": std::fs::canonicalize(&token_file).map_err(|e| format!("{}: {e}", token_file.display()))?,
                   "label": label, "passphrase": read_secret(&passphrase_file)?,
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
        Command::Revoke { device } => out(ipc::call(
            &paths,
            json!({"op": "revoke", "device": device}),
        )?),
        Command::Jobs => out(ipc::call(&paths, json!({"op": "jobs"}))?),
        Command::Pause { job } => out(ipc::call(&paths, json!({"op": "pause", "job": job}))?),
        Command::Resume { job } => out(ipc::call(&paths, json!({"op": "resume", "job": job}))?),
        Command::Cancel { job } => out(ipc::call(&paths, json!({"op": "cancel", "job": job}))?),
        Command::Wait { job, timeout } => wait(&paths, job, timeout, cli.json),
    }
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
