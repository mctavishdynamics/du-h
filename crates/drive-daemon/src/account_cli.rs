//! `drive account`: the account at the service, a storage of its own, the
//! export of everything that the service holds, and the closure.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, Subcommand};
use drive_daemon::paths::Paths;
use drive_daemon::{ipc, text};
use serde_json::{json, Value};

use super::{absolute, absolute_file, agrees, is_person, print, read_secret};

/// The service, for a computer that holds no vault yet.
#[derive(Args, Default)]
pub struct At {
    /// The service, when this computer holds no vault.
    #[arg(long, global = true)]
    service: Option<String>,
    /// A file with an account session, for scripts. Without it, the session of
    /// `drive sign-in`.
    #[arg(long, global = true)]
    token_file: Option<PathBuf>,
}

#[derive(Subcommand)]
pub enum AccountCommand {
    /// Show the state of the account, its space, its vaults and its storage.
    /// This is also what the command does without a word after it.
    Show,
    /// Accept the invitation to a service with the code that its administrator
    /// gave you.
    Accept {
        /// The code, or - for a line of standard input.
        code: String,
    },
    /// Write everything that the service holds about you into a folder: the
    /// encrypted files, which `drive-recover` restores with your kit alone,
    /// and the records of the account. The same folder again brings it up to
    /// date, and goes on after an interruption.
    Export {
        folder: Option<PathBuf>,
        /// Begin and do not wait for the end.
        #[arg(long, requires = "folder")]
        no_wait: bool,
        /// Stop the export that runs.
        #[arg(long, conflicts_with = "folder")]
        stop: bool,
    },
    /// Give your own storage to the service, or take it back.
    Storage {
        #[command(subcommand)]
        command: StorageCommand,
    },
    /// Close the account. Its vaults are deleted after a waiting time.
    Close {
        #[arg(long)]
        yes: bool,
    },
    /// Take the closure back while it waits.
    Reopen,
}

/// A kit names the storage locations of the day on which it was written.
const NEW_KIT: &str = "Your kit files still name the former storage. Make a new one with `drive \
                       refresh-kit`, and look at `drive profile`.";

#[derive(Subcommand)]
pub enum StorageCommand {
    /// Name an S3 bucket of yours. Use credentials that can read, write and
    /// list and cannot delete. The service keeps them sealed.
    Set {
        /// `bucket`: a change counts as saved when it is there. `mirror`: the
        /// service copies there afterwards.
        #[arg(value_parser = ["bucket", "mirror"])]
        kind: String,
        /// s3://bucket/folder
        source: String,
        /// The https address of the provider.
        #[arg(long)]
        endpoint: String,
        #[arg(long, default_value = "us-east-1")]
        region: String,
        /// The profile of ~/.aws/credentials with the credentials for the
        /// service. Without it the service keeps those that it has.
        #[arg(long)]
        profile: Option<String>,
    },
    /// Let the service forget your storage. What is in it stays.
    Remove {
        #[arg(long)]
        yes: bool,
    },
}

fn progress(v: &Value) {
    use std::io::Write;
    eprint!(
        "\r{} files, {}   ",
        v["files"],
        text::size(v["bytes"].as_u64().unwrap_or(0))
    );
    let _ = std::io::stderr().flush();
}

fn wait_export(paths: &Paths, json_out: bool) -> Result<ExitCode, String> {
    loop {
        let v = ipc::call(paths, json!({"op": "account-export-status"}))?;
        if v["state"] != "running" {
            if is_person() {
                eprintln!();
            }
            print("account-export", &v, json_out);
            return Ok(ExitCode::from(match v["state"].as_str() {
                Some("complete" | "none") => 0,
                Some("incomplete") => 3,
                _ => 5,
            }));
        }
        if is_person() {
            progress(&v);
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

pub fn run(
    paths: &Paths,
    command: Option<AccountCommand>,
    at: At,
    json_out: bool,
) -> Result<ExitCode, String> {
    let token = absolute_file(at.token_file)?;
    let ask = |mut req: Value| {
        req["service"] = json!(at.service);
        req["tokenFile"] = json!(token);
        ipc::call(paths, req)
    };
    let shown = |v: Value| {
        print("account", &v, json_out);
        Ok(ExitCode::SUCCESS)
    };
    match command.unwrap_or(AccountCommand::Show) {
        AccountCommand::Show => shown(ask(json!({"op": "account"}))?),
        AccountCommand::Accept { code } => {
            let code = match code.as_str() {
                "-" => read_secret("-".as_ref())?,
                _ => code,
            };
            shown(ask(json!({"op": "account-accept", "code": code}))?)
        }
        AccountCommand::Export { stop: true, .. } => {
            ipc::call(paths, json!({"op": "account-export-stop"}))?;
            wait_export(paths, json_out)
        }
        AccountCommand::Export { folder: None, .. } => {
            let v = ipc::call(paths, json!({"op": "account-export-status"}))?;
            print("account-export", &v, json_out);
            Ok(ExitCode::SUCCESS)
        }
        AccountCommand::Export {
            folder: Some(to),
            no_wait,
            ..
        } => {
            let v = ask(json!({"op": "account-export", "to": absolute(&to)?}))?;
            if no_wait {
                print("account-export", &v, json_out);
                return Ok(ExitCode::SUCCESS);
            }
            wait_export(paths, json_out)
        }
        AccountCommand::Storage {
            command:
                StorageCommand::Set {
                    kind,
                    source,
                    endpoint,
                    region,
                    profile,
                },
        } => {
            let place = source.strip_prefix("s3://").filter(|p| !p.is_empty());
            let place = place.ok_or("the storage is named s3://bucket/folder")?;
            let (bucket, prefix) = place.split_once('/').unwrap_or((place, ""));
            let mut storage = json!({ "kind": kind, "endpoint": endpoint, "region": region,
                "bucket": bucket, "prefix": prefix.trim_matches('/') });
            if let Some(p) = profile {
                let keys = drive_recover::s3::profile_keys(&p).map_err(|e| e.message)?;
                storage["accessKey"] = json!(keys.access_key);
                storage["secretKey"] = json!(keys.secret_key);
            }
            let done = shown(ask(json!({"op": "account-storage", "storage": storage}))?);
            eprintln!("{NEW_KIT}");
            done
        }
        AccountCommand::Storage {
            command: StorageCommand::Remove { yes },
        } => {
            let question = "The service forgets your storage and copies nothing more there. What \
                            is in it stays, and gets older. Go on?";
            if !yes && !(is_person() && agrees(question)?) {
                return Err("nothing was changed; confirm it with --yes".into());
            }
            let done = shown(ask(json!({"op": "account-storage-remove"}))?);
            eprintln!("{NEW_KIT}");
            done
        }
        AccountCommand::Close { yes } => {
            let now = ask(json!({"op": "account"}))?;
            for loss in now["losses"].as_array().into_iter().flatten() {
                eprintln!("{}", text::clean(loss.as_str().unwrap_or("")));
            }
            eprintln!(
                "It happens after a waiting time. Until then you read, export with `drive account \
                 export`, and take it back with `drive account reopen`."
            );
            if !yes && !(is_person() && agrees("Close the account?")?) {
                return Err("nothing was changed; confirm it with --yes".into());
            }
            let vaults: Vec<&Value> = now["vaults"].as_array().into_iter().flatten().collect();
            let vaults: Vec<&Value> = vaults.iter().map(|v| &v["vaultId"]).collect();
            shown(ask(json!({"op": "account-close", "vaults": vaults}))?)
        }
        AccountCommand::Reopen => shown(ask(json!({"op": "account-reopen"}))?),
    }
}
