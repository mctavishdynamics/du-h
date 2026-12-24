//! `drive share`: the shared folders of this computer and the people in them.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::Subcommand;
use drive_daemon::paths::Paths;
use drive_daemon::{ipc, text};
use serde_json::{json, Value};

use super::{absolute_file, agrees, is_person, passphrase, print, the_one};

/// The place of the own vault in `--to`.
const OWN: &str = "own";

#[derive(Subcommand)]
pub enum ShareCommand {
    /// List the shared folders of this computer.
    List,
    /// Make a shared folder. It is a vault of its own that belongs to you;
    /// its recovery key is kept in your own vault.
    Create {
        name: String,
        /// Move what is in this folder of your vault into it.
        #[arg(long, value_name = "/FOLDER")]
        from: Option<String>,
        /// A file with the unlock passphrase of this computer, or - for a
        /// line of standard input. Only the first shared folder needs it.
        #[arg(long)]
        passphrase_file: Option<PathBuf>,
    },
    /// Invite a person. It prints a code to give to them outside the service.
    Invite {
        folder: String,
        /// The name that the people of the folder see.
        person: String,
        /// Read only, change files too, or act for you in this folder.
        #[arg(long, value_parser = ["read", "contribute", "manage"], default_value = "read")]
        role: String,
    },
    /// Join a shared folder with the code of an invitation, or with the
    /// identifier of `drive share offers` on a further device.
    Join {
        code: String,
        /// The name of this device in the folder.
        #[arg(long, default_value = "computer")]
        label: String,
        #[arg(long)]
        service: Option<String>,
        #[arg(long)]
        token_file: Option<PathBuf>,
        /// As for `create`.
        #[arg(long)]
        passphrase_file: Option<PathBuf>,
        /// Wait until the owner approved this device.
        #[arg(long)]
        wait: bool,
    },
    /// The shared folders of your account that this computer does not hold.
    Offers,
    /// Who has access to a shared folder, and with which devices.
    People { folder: String },
    /// Remove a person with all their devices. What they downloaded stays
    /// with them.
    Remove {
        folder: String,
        /// The name, the identifier or its beginning.
        person: String,
        #[arg(long)]
        yes: bool,
    },
    /// Give up your access to a shared folder of somebody else.
    Leave {
        folder: String,
        #[arg(long)]
        yes: bool,
    },
    /// Take a folder off the list that this computer has no access to.
    Forget { folder: String },
    /// Say that you know that the owner of the folder can recover and read
    /// what you put into it.
    Understood { folder: String },
    /// Give a shared folder a new recovery key. The new kit goes into your
    /// own vault. An interrupted change goes on with the same command.
    NewRecoveryKey { folder: String },
    /// Move files and folders between your vault and the shared folders. It
    /// says who gains access and asks. With --in they come from that folder.
    Move {
        /// Paths of the vault.
        #[arg(required = true)]
        items: Vec<String>,
        /// The shared folder that receives them, or `own` for your vault.
        #[arg(long)]
        to: String,
        /// The folder there.
        #[arg(long, default_value = "/")]
        dest: String,
        /// Leave the source where it is.
        #[arg(long)]
        copy: bool,
        #[arg(long)]
        yes: bool,
        /// Wait until the move ends.
        #[arg(long)]
        wait: bool,
    },
    /// List the moves; resume, cancel or forget one.
    Moves {
        #[arg(value_parser = ["resume", "cancel", "forget"], requires = "id")]
        change: Option<String>,
        id: Option<String>,
    },
}

/// The identifier of a shared folder that `named` means.
pub fn folder(paths: &Paths, named: &str) -> Result<String, String> {
    let s = ipc::call(paths, json!({"op": "status"}))?;
    let list: Vec<Value> = s["shared"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| json!({ "vault": f["vault"], "label": f["name"] }))
        .collect();
    let one = the_one(&json!(list), "vault", named, "shared folder")?["vault"].clone();
    Ok(one.as_str().unwrap_or("").to_string())
}

/// Sends a request that puts something into a shared folder. The first time a
/// person says that they know who can read it.
pub fn told(paths: &Paths, vault: &str, req: Value) -> Result<Value, ipc::Refusal> {
    match ipc::ask(paths, req.clone()) {
        Err(r) if r.code.as_deref() == Some("tellRecovery") => {
            if !is_person() {
                return Err(ipc::Refusal {
                    text: format!("{} with `drive share understood {vault}`", r.text),
                    ..r
                });
            }
            eprintln!("{}.", text::clean(&r.text));
            if !agrees("Do you know it, and go on?")? {
                return Err("nothing was sent".to_string().into());
            }
            ipc::ask(paths, json!({"op": "share-told", "vault": vault}))?;
            ipc::ask(paths, req)
        }
        r => r,
    }
}

/// Asks for the unlock passphrase only when the daemon needs it.
fn with_passphrase(paths: &Paths, mut req: Value, file: Option<PathBuf>) -> Result<Value, String> {
    let asks = file.is_none();
    if !asks {
        req["passphrase"] = json!(passphrase(file, "unlock passphrase", false)?);
    }
    match ipc::ask(paths, req.clone()) {
        Err(r) if asks && r.code.as_deref() == Some("needsPassphrase") => {
            // Without a vault here it is a new one, which is typed twice.
            let new = ipc::call(paths, json!({"op": "status"}))?["vault"].is_null();
            req["passphrase"] = json!(passphrase(None, "unlock passphrase of this computer", new)?);
            ipc::call(paths, req)
        }
        r => r.map_err(|r| r.text),
    }
}

fn state_of(paths: &Paths, list: &str, id: &str, value: &str) -> Result<Value, String> {
    let s = ipc::call(paths, json!({"op": "status"}))?;
    let mut all = s[list].as_array().into_iter().flatten();
    let one = all.find(|v| v[id] == value).cloned();
    one.ok_or_else(|| "it is no longer on this computer".into())
}

fn wait_move(paths: &Paths, id: &str) -> Result<Value, String> {
    loop {
        let m = state_of(paths, "moves", "move", id)?;
        if m["state"] != "moving" {
            return Ok(m);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Shows what a move does and who gains access, and starts it.
fn start_move(paths: &Paths, mut req: Value, yes: bool) -> Result<Value, String> {
    req["op"] = json!("share-move");
    let plan = ipc::call(paths, req.clone())?;
    let shown = text::answer("share-move-plan", &plan);
    if !yes {
        if !is_person() {
            return Err(format!("{shown}Confirm with --yes"));
        }
        eprint!("{shown}");
        if !agrees("Start?")? {
            return Err("nothing was moved".into());
        }
    }
    req["confirm"] = plan["confirm"].clone();
    let to = req["to"].as_str().unwrap_or("").to_string();
    told(paths, &to, req).map_err(|r| r.text)
}

pub fn run(
    paths: &Paths,
    command: ShareCommand,
    from: Option<&str>,
    json_out: bool,
) -> Result<ExitCode, String> {
    let out = |op: &str, v: Value| {
        print(op, &v, json_out);
        Ok(ExitCode::SUCCESS)
    };
    let about = |op: &str, named: &str| -> Result<Value, String> {
        Ok(json!({"op": op, "vault": folder(paths, named)?}))
    };
    match command {
        ShareCommand::List => {
            let s = ipc::call(paths, json!({"op": "status"}))?;
            out(
                "share-list",
                json!({"ok": true, "shared": s["shared"], "problem": s["sharedProblem"]}),
            )
        }
        ShareCommand::Create {
            name,
            from,
            passphrase_file,
        } => {
            let req = json!({"op": "share-create", "name": name});
            let mut made = with_passphrase(paths, req, passphrase_file)?;
            if let Some(from) = from {
                // Nobody else is in the new folder, so nobody gains access.
                let req = json!({"to": made["vault"], "items": [from], "becomes": true});
                let m = start_move(paths, req, true).map_err(|e| {
                    format!("the shared folder is made and empty; {from} was not moved: {e}")
                })?;
                made["move"] = m["move"].clone();
            }
            out("share-create", made)
        }
        ShareCommand::Invite {
            folder: f,
            person,
            role,
        } => {
            let mut req = about("share-invite", &f)?;
            req["name"] = json!(person);
            req["role"] = json!(role);
            out("share-invite", ipc::call(paths, req)?)
        }
        ShareCommand::Join {
            code,
            label,
            service,
            token_file,
            passphrase_file,
            wait,
        } => {
            let mut req = json!({"op": "share-join", "label": label, "service": service});
            if token_file.is_some() {
                req["tokenFile"] = json!(absolute_file(token_file)?);
            }
            let key = if code.starts_with("share-") {
                "code"
            } else {
                "vault"
            };
            req[key] = json!(code);
            let r = with_passphrase(paths, req, passphrase_file)?;
            if !wait {
                return out("share-join", r);
            }
            if !json_out {
                print("share-join", &r, false);
            }
            let vault = r["vault"].as_str().unwrap_or("").to_string();
            let end = Instant::now() + Duration::from_secs(1800);
            loop {
                let s = state_of(paths, "shared", "vault", &vault)?;
                match s["state"].as_str() {
                    Some("here") if s["online"] == true => return out("share-joined", s),
                    Some("joining" | "here") if Instant::now() < end => {
                        std::thread::sleep(Duration::from_millis(300))
                    }
                    _ => {
                        let why = s["problem"].as_str().unwrap_or("nobody approved it");
                        return Err(format!("this device did not join: {why}"));
                    }
                }
            }
        }
        ShareCommand::Offers => out(
            "share-offers",
            ipc::call(paths, json!({"op": "share-offers"}))?,
        ),
        ShareCommand::People { folder: f } => out(
            "share-people",
            ipc::call(paths, about("share-people", &f)?)?,
        ),
        ShareCommand::Remove {
            folder: f,
            person,
            yes,
        } => {
            let r = ipc::call(paths, about("share-people", &f)?)?;
            let list: Vec<Value> = r["people"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| json!({ "member": p["member"], "label": p["name"], "all": p }))
                .collect();
            let p = the_one(&json!(list), "member", &person, "person")?["all"].clone();
            if !yes {
                let shown = text::answer("share-people", &json!({ "people": [p] }));
                let effect = "Every device of this person loses its access at once. What they \
                              downloaded stays with them";
                if !is_person() {
                    return Err(format!("{shown}{effect}. Confirm with --yes"));
                }
                eprintln!("{shown}{effect}.");
                if !agrees("Remove this person?")? {
                    return Err("nothing was changed".into());
                }
            }
            let mut req = about("share-remove", &f)?;
            req["member"] = p["member"].clone();
            out("share-remove", ipc::call(paths, req)?)
        }
        ShareCommand::Leave { folder: f, yes } => {
            if !yes {
                let effect = "You lose your access to this folder, and this computer its keys \
                              and jobs. Files that you downloaded stay";
                if !is_person() {
                    return Err(format!("{effect}. Confirm with --yes"));
                }
                eprintln!("{effect}.");
                if !agrees("Leave the folder?")? {
                    return Err("nothing was changed".into());
                }
            }
            out("share-leave", ipc::call(paths, about("share-leave", &f)?)?)
        }
        ShareCommand::Forget { folder: f } => out(
            "share-forget",
            ipc::call(paths, about("share-forget", &f)?)?,
        ),
        ShareCommand::Understood { folder: f } => {
            out("share-told", ipc::call(paths, about("share-told", &f)?)?)
        }
        ShareCommand::NewRecoveryKey { folder: f } => out(
            "share-recovery-key",
            ipc::call(paths, about("share-recovery-key", &f)?)?,
        ),
        ShareCommand::Move {
            items,
            to,
            dest,
            copy,
            yes,
            wait,
        } => {
            let to = match to.as_str() {
                OWN => Value::Null,
                f => json!(folder(paths, f)?),
            };
            let req = json!({"from": from, "to": to, "items": items, "dest": dest, "copy": copy});
            let r = start_move(paths, req, yes)?;
            if !wait {
                return out("share-move", r);
            }
            let m = wait_move(paths, r["move"].as_str().unwrap_or(""))?;
            let code = u8::from(m["state"] != "complete") * 3;
            print("share-moves", &json!({ "moves": [m] }), json_out);
            Ok(ExitCode::from(code))
        }
        ShareCommand::Moves { change, id } => {
            let s = ipc::call(paths, json!({"op": "status"}))?;
            let Some(change) = change else {
                return out("share-moves", json!({"ok": true, "moves": s["moves"]}));
            };
            let one = the_one(&s["moves"], "move", &id.unwrap_or_default(), "move")?;
            let req = json!({"op": "move-change", "move": one["move"], "change": change});
            out("move-change", ipc::call(paths, req)?)
        }
    }
}

/// Uploads and imports into a shared folder ask first; others go through.
pub fn into(paths: &Paths, about: Option<&str>, req: Value) -> Result<Value, ipc::Refusal> {
    match about {
        Some(vault) => told(paths, vault, req),
        None => ipc::ask(paths, req),
    }
}
