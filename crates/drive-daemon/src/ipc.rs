//! The local interface of the daemon: a Unix socket in a folder readable by
//! the user only, or a named pipe of Windows for this user alone. A connection is accepted only from a process of the same
//! user, checked by peer credentials, and every request carries the token
//! from a file readable by the user only. Messages are JSON lines with a
//! protocol version.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use age::secrecy::SecretString;
use serde_json::{json, Value};
use zeroize::Zeroizing;

use drive_files::sync::runner::Answer;
use drive_system::link::{Listener, Stream};

use crate::batch::Collision;
use crate::daemon::Daemon;
use crate::paths::{write_private, Paths};

/// The IPC protocol version.
pub const IPC_VERSION: u64 = 1;

/// The token of the daemon, made once.
pub fn token(paths: &Paths) -> Result<String, String> {
    match std::fs::read_to_string(paths.token()) {
        Ok(t) => Ok(t.trim().to_string()),
        Err(_) => {
            let t = drive_archive::Id::random().hex() + &drive_archive::Id::random().hex();
            write_private(&paths.token(), t.as_bytes())?;
            Ok(t)
        }
    }
}

/// Serves the socket until the process ends.
pub fn serve(daemon: Arc<Daemon>) -> Result<(), String> {
    let socket = daemon.paths.socket();
    if Listener::exists(&socket) {
        if Stream::connect(&socket).is_ok() {
            return Err(format!("a daemon already serves {}", socket.display()));
        }
        Listener::clear(&socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    }
    let token = token(&daemon.paths)?;
    let listener = Listener::bind(&socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    eprintln!("drive daemon: serving {}", socket.display());
    loop {
        let Ok(stream) = listener.accept() else {
            // Such as too many open files: it passes.
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        if !stream.peer().is_some_and(|p| p.mine) {
            continue;
        }
        let daemon = daemon.clone();
        let token = token.clone();
        std::thread::spawn(move || connection(daemon, stream, &token));
    }
}

fn connection(daemon: Arc<Daemon>, stream: Stream, token: &str) {
    let mut writer = match stream.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { return };
        let request = serde_json::from_str::<Value>(&line);
        // The events take the connection for themselves.
        let mut listener = None;
        let mut heard = daemon.clone();
        let reply = match request {
            Ok(req) if req["op"] == "subscribe" => {
                let mut reply = admit(&daemon, &req, token);
                // The changes of one shared folder, when it is named.
                match req["vault"].as_str() {
                    Some(v) if reply["ok"] == true && daemon.vault_id().as_deref() != Some(v) => {
                        match daemon.shares.get(v) {
                            Ok(share) => heard = share.daemon.clone(),
                            Err(e) => reply = json!({"ok": false, "error": e}),
                        }
                    }
                    _ => {}
                }
                if reply["ok"] == true {
                    listener = crate::events::Place::take();
                    if listener.is_none() {
                        reply =
                            json!({"ok": false, "error": "too many programs listen to the daemon"});
                    }
                }
                reply
            }
            Ok(req) => handle(&daemon, &req, token),
            Err(e) => json!({"ok": false, "error": format!("the request does not parse: {e}")}),
        };
        let sent = writeln!(writer, "{reply}");
        if reply["switching"] == true {
            crate::kept::start_again();
        }
        if sent.is_err() {
            return;
        }
        if let Some(place) = listener {
            return crate::events::send(&heard, writer, place);
        }
    }
}

/// The folder of an upload: `destId` names the one that a window shows,
/// `dest` is a path that a person typed.
fn destination(daemon: &Daemon, req: &Value) -> Result<String, String> {
    match req["destId"].as_str() {
        Some(id) => daemon.folder_path(id),
        None => text(req, "dest").map(str::to_string),
    }
}

fn text<'a>(req: &'a Value, key: &str) -> Result<&'a str, String> {
    req[key]
        .as_str()
        .ok_or_else(|| format!("the request needs {key}"))
}

/// A passphrase; an empty one is none.
fn secret(req: &Value, key: &str) -> Option<SecretString> {
    let text = req[key].as_str().filter(|t| !t.is_empty())?;
    Some(SecretString::from(text.to_string()))
}

/// The deployment that a request names, and whether the owner agreed.
fn chosen(req: &Value) -> Option<crate::profile::Chosen<'_>> {
    Some(crate::profile::Chosen {
        id: req["profile"].as_str()?,
        agreed: req["agree"] == true,
    })
}

/// A token file that a script names, or the session of the sign-in.
fn token_file(daemon: &Daemon, req: &Value) -> std::path::PathBuf {
    match req["tokenFile"].as_str() {
        Some(f) => f.into(),
        None => crate::account::token_file(&daemon.paths),
    }
}

/// Whether a request may be answered: the version, the token, and a daemon
/// that stays.
fn admit(daemon: &Daemon, req: &Value, token: &str) -> Value {
    if req["v"].as_u64() != Some(IPC_VERSION) {
        return json!({"ok": false, "error": "updateNeeded", "message": "the client and the daemon speak different versions; update both", "version": IPC_VERSION});
    }
    // The token is compared in constant time.
    let given = req["token"].as_str().unwrap_or("").as_bytes();
    if given.len() != token.len()
        || given
            .iter()
            .zip(token.as_bytes())
            .fold(0u8, |a, (x, y)| a | (x ^ y))
            != 0
    {
        return json!({"ok": false, "error": "the token does not match"});
    }
    if daemon.is_leaving() {
        return json!({"ok": false, "error": "the daemon is starting again"});
    }
    json!({"ok": true, "events": true})
}

fn handle(daemon: &Arc<Daemon>, req: &Value, token: &str) -> Value {
    let admitted = admit(daemon, req, token);
    if admitted["ok"] != true {
        return admitted;
    }
    let result = (|| -> Result<Value, String> {
        let op = text(req, "op")?;
        if let Some(r) = share_op(daemon, op, req) {
            return r;
        }
        if let Some(r) = daemon.hosting_op(op, req) {
            return r;
        }
        // A request about a shared folder goes to the daemon of that vault.
        let folder;
        let daemon = match req["vault"].as_str() {
            Some(v) if daemon.vault_id().as_deref() != Some(v) => {
                if OF_THE_COMPUTER.contains(&op) {
                    return Err(format!("{op} is not about one shared folder"));
                }
                if matches!(op, "upload" | "upload-tree" | "import") {
                    daemon.check_told(v)?;
                }
                folder = daemon.shares.get(v)?.daemon.clone();
                &folder
            }
            _ => daemon,
        };
        if let Some(r) = daemon.fetch_op(op, req) {
            return r;
        }
        match op {
            "status" => daemon.status(),
            "change-passphrase" => daemon.change_passphrase(
                secret(req, "passphrase").ok_or("the request needs passphrase")?,
                secret(req, "newPassphrase").ok_or("the request needs newPassphrase")?,
            ),
            "pair-cancel" => daemon.pair_cancel(),
            "forget-jobs" => daemon.forget_jobs(req["job"].as_i64()),
            "create-vault" => daemon.create_vault(
                text(req, "service")?,
                &token_file(daemon, req),
                text(req, "label")?,
                SecretString::from(text(req, "passphrase")?.to_string()),
                Path::new(text(req, "kitOut")?),
                secret(req, "kitPassphrase"),
                req["keyring"] == true,
                req["name"].as_str(),
                chosen(req),
            ),
            "profile" => match req["service"].as_str() {
                Some(service) => daemon.profiles(service, &token_file(daemon, req)),
                None => daemon.profile(),
            },
            "set-profile" => daemon.set_profile(&chosen(req).ok_or("the request needs profile")?),
            "unlock" => daemon.unlock(SecretString::from(text(req, "passphrase")?.to_string())),
            "unlock-keyring" => daemon.unlock_with_keyring(),
            "keyring" => daemon.set_keyring(req["on"] == true),
            "lock" => daemon.lock_all(),
            "screen-lock" => daemon.set_screen_lock(req["on"] == true),
            "coverage" => daemon.coverage(),
            "sign-in" => daemon.sign_in(text(req, "service")?),
            "sign-out" => daemon.sign_out(),
            "service-info" => daemon.service_info(),
            "vaults" => Ok(json!({ "vaults": crate::kept::list(&daemon.paths) })),
            "switch-vault" => daemon.switch(req["to"].as_str()),
            "history" => daemon.history(),
            "history-resolve" => {
                daemon.resolve_history(text(req, "keep")?, &req["lost"], text(req, "confirm")?)
            }
            "recovery-key" => daemon.recovery_key(),
            "recovery-key-begin" => {
                daemon.begin_recovery_key(Path::new(text(req, "out")?), secret(req, "passphrase"))
            }
            "recovery-key-finish" => {
                daemon.finish_recovery_key(Path::new(text(req, "path")?), secret(req, "passphrase"))
            }
            "recovery-key-cancel" => daemon.cancel_recovery_key(),
            "ask-owner" => daemon.ask_owner(),
            "owner-status" => daemon.owner_status(text(req, "request")?),
            "refresh-kit" => daemon.refresh_kit(
                Path::new(text(req, "path")?),
                Path::new(text(req, "out")?),
                secret(req, "passphrase"),
                secret(req, "newPassphrase"),
            ),
            "export-kit" => {
                daemon.export_kit(Path::new(text(req, "out")?), secret(req, "passphrase"))
            }
            "test-kit" => daemon.test_kit(Path::new(text(req, "path")?), secret(req, "passphrase")),
            "preview-data" => daemon.preview_data(
                text(req, "path")?,
                req["role"].as_str().unwrap_or("thumbnail"),
            ),
            "upload" => daemon.upload(
                Path::new(text(req, "source")?),
                &destination(daemon, req)?,
                Collision::parse(&req["collision"])?,
            ),
            "upload-tree" => {
                let sources: Vec<std::path::PathBuf> =
                    serde_json::from_value(req["sources"].clone())
                        .map_err(|_| "the request needs sources")?;
                daemon.upload_all(
                    &sources,
                    &destination(daemon, req)?,
                    Collision::parse(&req["collision"])?,
                    req["each"] == true,
                    req["watch"].as_str(),
                )
            }
            "upload-progress" => daemon.upload_progress(text(req, "watch")?, req["stop"] == true),
            "import" => daemon.import(
                Path::new(text(req, "source")?),
                text(req, "dest")?,
                req["dryRun"] == true,
            ),
            "compare" => daemon.compare(
                Path::new(text(req, "source")?),
                text(req, "dest")?,
                req["full"] == true,
            ),
            "import-recovered" => daemon.import_start(req, secret(req, "passphrase")),
            "import-status" => daemon.import_status(req["problemsFrom"].as_u64().unwrap_or(0)),
            "import-pause" => daemon.import_pause(),
            "import-resume" => daemon.import_resume(req, secret(req, "passphrase")),
            "import-cancel" => daemon.import_cancel(),
            "restore-recovered" => daemon.restore_start(req, secret(req, "passphrase")),
            "restore-status" => daemon.restore_status(req["from"].as_u64().unwrap_or(0)),
            "restore-pause" => daemon.restore_pause(),
            "restore-resume" => daemon.restore_resume(req, secret(req, "passphrase")),
            "restore-cancel" => daemon.restore_cancel(),
            "drill" => daemon.drill_start(
                Path::new(text(req, "kit")?),
                secret(req, "passphrase"),
                req["name"].as_str(),
            ),
            "drill-status" => Ok(daemon.drill_status()),
            "drill-stop" => Ok(daemon.drill_stop()),
            "versions" => daemon.versions(text(req, "path")?),
            "restore-version" => daemon.restore_version(
                text(req, "path")?,
                req["revision"]
                    .as_u64()
                    .ok_or("the request needs revision")?,
            ),
            "download" => daemon.download(req, Path::new(text(req, "dest")?)),
            "open" => daemon.open_file(req),
            "verify" => daemon.verify(req),
            "verify-all" => daemon.verify_all(),
            "verify-all-status" => Ok(daemon.verify_found()),
            "verify-all-stop" => Ok(daemon.verify_stop()),
            "restart" => daemon.restart(req["job"].as_i64().ok_or("the request needs job")?),
            "pair" => daemon.pair(
                text(req, "service")?,
                &token_file(daemon, req),
                text(req, "label")?,
                SecretString::from(text(req, "passphrase")?.to_string()),
                req["capabilities"].as_u64().unwrap_or(3),
                req["keyring"] == true,
            ),
            "pair-status" => daemon.pair_status(),
            "pairings" => daemon.pairings(),
            "approve" => daemon.approve(
                text(req, "request")?,
                text(req, "code")?,
                text(req, "label")?,
                req["capabilities"].as_u64().unwrap_or(0),
            ),
            "reject" => daemon.reject(text(req, "request")?),
            "devices" => daemon.devices(),
            "snapshot" => daemon.snapshot(),
            "tree" => daemon.tree(
                text(req, "change")?,
                text(req, "path")?,
                req["arg"].as_str(),
                req["keepBoth"] == true,
            ),
            "folder-placement" => daemon.folder_placement(
                text(req, "path")?,
                match &req["targets"] {
                    serde_json::Value::Null => None,
                    list => Some(
                        serde_json::from_value(list.clone())
                            .map_err(|_| "targets is a list of storages")?,
                    ),
                },
            ),
            "ls" => daemon.ls(text(req, "path")?),
            "uploading" => daemon.uploading(req),
            "view" => {
                if req["view"] == "search" {
                    daemon.index_due();
                }
                daemon.view(text(req, "view")?, &req["params"])
            }
            "refresh" => daemon.refresh(),
            "convertible" => daemon.convertible(req["path"].as_str()),
            "play" if !req["server"].is_null() => daemon.play_converted(
                text(req, "path")?,
                req["server"]
                    .as_u64()
                    .ok_or("server is a number of lines")?,
            ),
            "play" => daemon.play(
                text(req, "path")?,
                req["original"] == true,
                req["low"] == true,
            ),
            // The former name; an older window or script uses it.
            "make-previews" | "streaming-copies" => daemon.make_previews(text(req, "path")?),
            "redirect" => daemon.redirect(
                req["job"].as_i64().ok_or("the request needs job")?,
                req["to"].as_str(),
                req["name"].as_str(),
                req["newVersion"] == true,
                req["keepBoth"] == true,
            ),
            "mount" => daemon.mount(Path::new(text(req, "dir")?)),
            "unmount" => daemon.unmount(),
            "sync-add" => {
                let ignore = req["ignore"].as_array().into_iter().flatten();
                let ignore = ignore.filter_map(|p| p.as_str().map(str::to_string));
                daemon.sync_add(
                    Path::new(text(req, "dir")?),
                    text(req, "to")?,
                    ignore.collect(),
                )
            }
            "sync-list" => Ok(json!({ "syncs": daemon.sync_states(true)? })),
            "sync-pause" => daemon.sync_pause(text(req, "sync")?, true),
            "sync-resume" => daemon.sync_pause(text(req, "sync")?, false),
            "sync-remove" => daemon.sync_remove(text(req, "sync")?),
            "sync-rejoin" => daemon.sync_rejoin(text(req, "sync")?),
            "sync-approve" | "sync-keep" => {
                let answer = match text(req, "op")? {
                    "sync-keep" => Answer::Keep,
                    _ => Answer::Approve,
                };
                daemon.sync_answer(text(req, "sync")?, answer, req["question"].as_str())
            }
            "stop-playing" => {
                match req["url"].as_str() {
                    Some(url) => daemon.stop_playing_at(url),
                    None => daemon.stop_playing(),
                }
                Ok(serde_json::json!({ "stopped": true }))
            }
            "index" if req["rebuild"] == true => daemon.rebuild_index(),
            "index" => daemon.index_state(),
            "worker-order" => daemon.order_worker(text(req, "device")?, &req["change"]),
            "search" => daemon.search(text(req, "query")?, req["trash"].as_bool().unwrap_or(false)),
            "preview" => daemon.preview(
                text(req, "path")?,
                req["role"].as_str().unwrap_or("thumbnail"),
                Path::new(text(req, "out")?),
            ),
            "purge" => daemon.purge(
                text(req, "path")?,
                req["version"].as_u64(),
                req["live"].as_bool().unwrap_or(false),
            ),
            "gc-plan" if req["preview"] == true => daemon.gc_preview(req["expireTrash"] == true),
            "gc-plan" => daemon.gc_plan(req["expireTrash"].as_bool().unwrap_or(false)),
            "version-limit" => daemon.version_limit(req),
            "set-version-limit" => daemon.set_version_limit(req),
            "confirm-version-limit" => daemon.confirm_version_limit(req),
            "gc-list" => daemon.gc_list(),
            "gc-cancel" => daemon.gc_cancel(text(req, "plan")?),
            "send-keys" => daemon.send_keys(),
            "revoke" => daemon.revoke(text(req, "device")?),
            "access-add" => daemon.access_add(
                text(req, "name")?,
                crate::keystore::AccessPath {
                    source: text(req, "source")?.to_string(),
                    endpoint: req["endpoint"].as_str().map(str::to_string),
                    region: req["region"].as_str().map(str::to_string),
                    virtual_hosted: req["virtualHosted"].as_bool().unwrap_or(false),
                    access_key: req["accessKey"].as_str().map(str::to_string),
                    secret_key: req["secretKey"].as_str().map(str::to_string),
                    target_id: req["target"].as_str().map(str::to_string),
                },
            ),
            "access-remove" => daemon.access_remove(text(req, "name")?),
            "access-list" => daemon.access_list(),
            "access-check" => daemon.access_check(req["name"].as_str()),
            "jobs" => daemon.jobs(req),
            "job" => daemon.job(req["job"].as_i64().ok_or("the request needs job")?),
            "pause" => daemon.pause(req["job"].as_i64()),
            "resume" => daemon.resume(req["job"].as_i64()),
            "limits" => daemon.set_limits(req),
            "priority" => daemon.set_priority(
                req["job"].as_i64().ok_or("the request needs job")?,
                req["priority"]
                    .as_i64()
                    .ok_or("the request needs priority")?,
            ),
            "cancel" => daemon.cancel(req["job"].as_i64().ok_or("the request needs job")?),
            other => Err(format!("unknown operation {other}")),
        }
    })();
    match result {
        Ok(mut v) => {
            v["ok"] = json!(true);
            v
        }
        Err(e) => json!({"ok": false, "code": code_of(&e), "error": e}),
    }
}

/// What concerns the whole computer, or only the own vault.
const OF_THE_COMPUTER: &[&str] = &[
    "ask-owner",
    "change-passphrase",
    "create-vault",
    "export-kit",
    "import-recovered",
    "keyring",
    "limits",
    "lock",
    "pair",
    "pair-cancel",
    "pair-status",
    "recovery-key-begin",
    "recovery-key-cancel",
    "recovery-key-finish",
    "refresh-kit",
    "restore-recovered",
    "screen-lock",
    "service-info",
    "sign-in",
    "sign-out",
    "switch-vault",
    "test-kit",
    "unlock",
    "unlock-keyring",
    "vaults",
];

/// Whether a request is about one vault, so that a client that shows a shared
/// folder names it. The restore and the import of an old vault belong to the
/// own one.
pub fn about_one_vault(op: &str) -> bool {
    let other = ["share-", "account", "restore", "import"];
    !OF_THE_COMPUTER.contains(&op)
        && !matches!(op, "status" | "move-change")
        && !other.iter().any(|o| op.starts_with(o))
}

/// The operations on the shared folders themselves; none for the others.
fn share_op(daemon: &Arc<Daemon>, op: &str, req: &Value) -> Option<Result<Value, String>> {
    let vault = || text(req, "vault");
    let r = match op {
        "share-create" => text(req, "name")
            .and_then(|name| daemon.share_create(req, name, secret(req, "passphrase"))),
        "share-join" => daemon.share_join(req, secret(req, "passphrase")),
        "share-offers" => daemon.share_offers(req),
        "share-invite" => {
            (|| daemon.share_invite(vault()?, text(req, "name")?, text(req, "role")?))()
        }
        "share-people" => vault().and_then(|v| daemon.share_people(v)),
        "share-remove" => (|| daemon.share_remove(vault()?, text(req, "member")?))(),
        "share-leave" => vault().and_then(|v| daemon.share_leave(v)),
        "share-forget" => vault().and_then(|v| daemon.share_forget(v)),
        "share-told" => vault().and_then(|v| daemon.share_told(v)),
        "share-recovery-key" => vault().and_then(|v| daemon.share_recovery_key(v)),
        "share-move" => daemon.share_move(req),
        "move-change" => (|| daemon.change_move(text(req, "move")?, text(req, "change")?))(),
        _ => return None,
    };
    Some(r)
}

/// A name for the refusals that a client answers with a question.
fn code_of(error: &str) -> Option<&'static str> {
    match error {
        crate::daemon::KIT_PROTECTED => Some("kitProtected"),
        crate::held::LOCKED => Some("locked"),
        crate::held::AWAY => Some("offline"),
        crate::held::REMOVED => Some("removed"),
        e if e.starts_with(drive_remote::profile::AGREE) => Some("agree"),
        crate::batch::STOPPED => Some("stopped"),
        crate::shared::NEEDS_PASSPHRASE => Some("needsPassphrase"),
        crate::shared::TELL => Some("tellRecovery"),
        e if e.starts_with(crate::moves::AUDIENCE) => Some("audience"),
        e if e.starts_with("folder gone: ") => Some("folderGone"),
        e if e.starts_with("a sibling named ") => Some("collision"),
        e if e.starts_with(crate::batch::COLLISION) => Some("collision"),
        _ => None,
    }
}

/// Why the daemon did not do something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// `kitProtected`, `locked`, `offline`, `removed`, `stopped`, `folderGone`,
    /// `needsPassphrase`, `tellRecovery`, `audience` or `collision`, for those that have a name. `silent` is the word of the client itself: the daemon
    /// runs and did not answer in time.
    pub code: Option<String>,
    pub text: String,
}

impl From<String> for Refusal {
    fn from(text: String) -> Self {
        Self { code: None, text }
    }
}

/// What a client says of a daemon that runs and does not answer.
pub const SILENT: &str = "the drive on this computer does not answer";

/// How long a client waits for the answer. A state comes at once, and a
/// reading may wait for the service. What changes something, or reads
/// whole files, takes as long as it takes.
fn patience(req: &Value) -> Option<Duration> {
    const READS: &[&str] = &[
        "account",
        "access-list",
        "coverage",
        "devices",
        "fetches",
        "gc-list",
        "history",
        "job",
        "ls",
        "uploading",
        "owner-status",
        "pair-status",
        "pairings",
        "preview-data",
        "profile",
        "recovery-key",
        "search",
        "service-info",
        "share-offers",
        "share-people",
        "sync-list",
        "vaults",
        "versions",
    ];
    let seconds = match req["op"].as_str()? {
        "status"
        | "jobs"
        | "upload-progress"
        | "import-status"
        | "restore-status"
        | "drill-status"
        | "verify-all-status"
        | "account-export-status" => 10,
        "view" if crate::daemon::VIEW_READS.contains(&req["view"].as_str()?) => 60,
        op if READS.contains(&op) => 60,
        _ => return None,
    };
    Some(Duration::from_secs(seconds))
}

/// Ends the daemon that holds the socket, also one that hangs. The journal
/// lets the next one go on. Whoever calls this starts that next one.
pub fn stop(paths: &Paths) -> Result<(), String> {
    let Ok(stream) = Stream::connect(&paths.socket()) else {
        return Ok(()); // Nobody holds it.
    };
    let Some(peer) = stream.peer().filter(|p| p.mine && p.pid > 1) else {
        return Err("the daemon belongs to another user".into());
    };
    drop(stream);
    if peer.pid == std::process::id() {
        return Err("the daemon is this program".into());
    }
    for (now, patience) in [(false, 3), (true, 5)] {
        drive_system::process::end(peer.pid, now);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(patience) {
            if Stream::connect(&paths.socket()).is_err() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Err("the daemon does not end".into())
}

/// What starts the daemon is the same for every client.
const NOT_RUNNING: &str = if cfg!(target_os = "linux") {
    "the daemon of the drive is not running. Start it with \
     `systemctl --user start drive-daemon`, or with `drive daemon` in another terminal"
} else {
    "the daemon of the drive is not running. Start it with `drive autostart on`, which also \
     starts it at each sign-in, or with `drive daemon` in another terminal"
};

/// Sends one request to the daemon and returns its answer.
pub fn call(paths: &Paths, request: Value) -> Result<Value, String> {
    ask(paths, request).map_err(|r| r.text)
}

/// The shared folder that every request of this program is about.
static ABOUT: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Makes the requests of this program that name no vault be about a shared
/// folder.
pub fn speak_of(vault: String) {
    let _ = ABOUT.set(vault);
}

/// A read or a write that ended early.
fn silent(e: std::io::Error) -> Refusal {
    match e.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => Refusal {
            code: Some("silent".into()),
            text: SILENT.into(),
        },
        _ => e.to_string().into(),
    }
}

/// Sends a request, and returns the connection on which the answer comes.
pub(crate) fn request(paths: &Paths, mut request: Value) -> Result<Stream, Refusal> {
    if let (Some(v), None) = (ABOUT.get(), request.get("vault")) {
        // The state of the computer lists the shared folders.
        if request["op"] != "status" {
            request["vault"] = json!(v);
        }
    }
    let token = std::fs::read_to_string(paths.token()).map_err(|_| NOT_RUNNING.to_string())?;
    request["v"] = json!(IPC_VERSION);
    request["token"] = json!(token.trim());
    let mut stream = Stream::connect(&paths.socket()).map_err(|e| {
        use std::io::ErrorKind::{ConnectionRefused, NotFound};
        match e.kind() {
            ConnectionRefused | NotFound => NOT_RUNNING.to_string(),
            _ => format!(
                "the daemon does not answer at {}: {e}",
                paths.socket().display()
            ),
        }
    })?;
    let patience = patience(&request);
    for set in [Stream::set_read_timeout, Stream::set_write_timeout] {
        set(&stream, patience).map_err(|e| e.to_string())?;
    }
    // A request may carry a passphrase: its text is overwritten after use.
    let mut line = Zeroizing::new(Vec::with_capacity(16 * 1024));
    serde_json::to_writer(&mut *line, &request).map_err(|e| e.to_string())?;
    line.push(b'\n');
    stream.write_all(&line).map_err(silent)?;
    for key in ["passphrase", "newPassphrase", "kitPassphrase"] {
        if let Some(Value::String(s)) = request.get_mut(key).map(Value::take) {
            drop(Zeroizing::new(s));
        }
    }
    Ok(stream)
}

/// As [`call`], with the code of a refusal.
pub fn ask(paths: &Paths, req: Value) -> Result<Value, Refusal> {
    let stream = request(paths, req)?;
    let mut line = String::new();
    BufReader::new(stream)
        .read_line(&mut line)
        .map_err(silent)?;
    let reply: Value =
        serde_json::from_str(&line).map_err(|e| format!("the daemon answer: {e}"))?;
    if reply["ok"].as_bool() == Some(true) {
        Ok(reply)
    } else {
        Err(Refusal {
            code: reply["code"].as_str().map(str::to_string),
            text: reply["message"]
                .as_str()
                .or(reply["error"].as_str())
                .unwrap_or("the daemon refused")
                .to_string(),
        })
    }
}
