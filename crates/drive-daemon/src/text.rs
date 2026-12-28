//! The answers of the daemon as text for a terminal. Names come from other
//! devices, and a reason can hold a name: everything goes out through
//! [`clean`], so that no name moves the cursor or turns text around.

use std::collections::HashMap;

use serde_json::Value;

/// Text without anything that a terminal acts on.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let hidden = matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{2028}' | '\u{2029}');
        if c.is_control() || hidden {
            out += &c.escape_unicode().to_string();
        } else {
            out.push(c);
        }
    }
    out
}

/// A number of bytes for people, such as 1.4 MB.
pub fn size(bytes: u64) -> String {
    let mut n = bytes as f64;
    for unit in ["B", "kB", "MB", "GB"] {
        if n < 999.5 {
            return match unit {
                "B" => format!("{bytes} B"),
                _ if n < 9.95 => format!("{n:.1} {unit}"),
                _ => format!("{n:.0} {unit}"),
            };
        }
        n /= 1000.;
    }
    format!("{n:.1} TB")
}

/// Unix seconds as a date and time in UTC.
pub fn time(at: u64) -> String {
    // Days to a date in the Gregorian calendar, counted from March.
    let (days, secs) = ((at / 86400) as i64 + 719_468, at % 86400);
    let (era, doe) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, (mp + 2) % 12 + 1);
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        secs / 3600,
        secs / 60 % 60
    )
}

/// One value as a cell of a table.
fn cell(v: &Value) -> String {
    match v {
        Value::Null => "-".into(),
        Value::String(s) => clean(s),
        Value::Bool(b) => if *b { "yes" } else { "no" }.into(),
        Value::Array(a) => a.iter().map(cell).collect::<Vec<_>>().join(", "),
        v => v.to_string(),
    }
}

/// Capabilities in words: all of them together are full access.
pub fn access(names: &str) -> String {
    match names.split([',', ' ']).any(|c| c == "manage") {
        true => "full access".into(),
        false => names.into(),
    }
}

fn when(v: &Value) -> String {
    v.as_u64().filter(|t| *t > 0).map_or("-".into(), time)
}

fn bytes(v: &Value) -> String {
    v.as_u64().map_or("-".into(), size)
}

/// The space, the places and the backup of the database, as the service
/// states them now.
fn storage(v: &Value) -> String {
    let u = &v["usage"];
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    let mut out = if u.is_object() {
        let (used, held, all) = (n("usedBytes"), n("reservedBytes"), n("quotaBytes"));
        format!(
            "{} of {} used, {} free{}\n",
            size(used),
            size(all),
            size(all.saturating_sub(used + held)),
            if held > 0 {
                format!(", {} held for open uploads", size(held))
            } else {
                String::new()
            }
        )
    } else {
        "The service does not say how much space is used.\n".into()
    };
    out += &list(
        &v["targets"],
        "The service names no storage.",
        &[
            "STORAGE",
            "ROLE",
            "STORED",
            "BEHIND",
            "CHECKED BY A DEVICE",
            "PROBLEM",
        ],
        |t| {
            vec![
                cell(&t["targetId"]),
                cell(&t["role"]),
                t["stored"]["bytes"].as_u64().map_or("-".into(), size),
                match t["lag"].as_u64() {
                    _ if t["drain"]["done"] == true => "can be retired".into(),
                    _ if t["drain"].is_object() => "being emptied".into(),
                    _ if t["state"] == "read-only" => "read-only".into(),
                    _ if t["partial"] == true => "holds a part".into(),
                    Some(0) => "no".into(),
                    lag => format!("{} revisions", lag.unwrap_or(0)),
                },
                if t["provisional"] == true {
                    "no"
                } else {
                    "yes"
                }
                .into(),
                cell(&t["lastError"]),
            ]
        },
    );
    for t in v["targets"].as_array().into_iter().flatten() {
        out += &provider_note(t);
        if t["role"] == "customer" && t["pendingBytes"].as_u64().unwrap_or(0) > 0 {
            out += &format!(
                "Your own storage covers revision {} of {}; {} are still to be copied.\n",
                t["covered"],
                v["head"],
                bytes(&t["pendingBytes"])
            );
        }
        for q in t["quotas"].as_array().into_iter().flatten() {
            let what = match q["kind"].as_str() {
                Some("data") => "files",
                Some("staging") => "unfinished uploads",
                _ => "previews",
            };
            out += &format!(
                "{}, room for {what}: {} of {} used.\n",
                cell(&t["targetId"]),
                size(q["usedBytes"].as_u64().unwrap_or(0)),
                size(q["limitBytes"].as_u64().unwrap_or(0))
            );
        }
        if let Some(why) = t["drain"]["why"].as_str() {
            out += &format!("{} cannot go yet: {}.\n", cell(&t["targetId"]), clean(why));
        }
    }
    let p = &v["placement"];
    if p["spread"] == true {
        out += &format!(
            "Each stored object is at {} of these places. A restore needs all that hold a part.\n",
            p["copies"]
        );
    }
    if let Some(n) = p["shortObjects"].as_u64().filter(|n| *n > 0) {
        out += &format!(
            "{n} stored objects ({}) have fewer than {} copies yet.\n",
            size(p["shortBytes"].as_u64().unwrap_or(0)),
            p["copies"]
        );
    }
    let b = &v["databaseBackup"];
    let tested = match b["testedAt"].as_u64() {
        Some(t) => format!("last restore test {}", time(t)),
        None => "never tested by a restore".into(),
    };
    out += "Database backup: ";
    out += &match b["state"].as_str() {
        Some("good") => format!("good on {}, {tested}", when(&b["at"])),
        Some("late") => format!("nothing new since {}, {tested}", when(&b["at"])),
        Some("off") => "off".into(),
        _ => "not known; the service heard of none".into(),
    };
    if b["testProblem"].is_string() {
        out += &format!("\nThe restore test failed: {}", cell(&b["testProblem"]));
    }
    out + "\nWithout it no file is lost, but a repair of the service takes longer.\n"
}

/// Columns of equal width; the last one is as long as it is.
fn table(head: &[&str], rows: Vec<Vec<String>>) -> String {
    let mut all = vec![head.iter().map(|h| h.to_string()).collect::<Vec<_>>()];
    all.extend(rows);
    let width = |i: usize| all.iter().map(|r| r[i].chars().count()).max().unwrap_or(0);
    let widths: Vec<usize> = (0..head.len()).map(width).collect();
    let mut out = String::new();
    for r in &all {
        let mut line = String::new();
        for (i, c) in r.iter().enumerate() {
            line += c;
            if i + 1 < r.len() {
                line += &" ".repeat(widths[i] - c.chars().count() + 2);
            }
        }
        out += line.trim_end();
        out.push('\n');
    }
    out
}

/// A table of a list in an answer, or a sentence when it is empty.
fn list(v: &Value, none: &str, head: &[&str], row: impl Fn(&Value) -> Vec<String>) -> String {
    match v.as_array() {
        Some(l) if !l.is_empty() => table(head, l.iter().map(row).collect()),
        _ => format!("{none}\n"),
    }
}

/// Any answer: one line for each field, lists and objects below their name.
fn plain(v: &Value, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    let flat = |v: &Value| match v {
        Value::Object(_) => false,
        Value::Array(a) => a.iter().all(|x| !x.is_object() && !x.is_array()),
        _ => true,
    };
    match v {
        Value::Object(m) => {
            for (k, x) in m.iter().filter(|(k, _)| depth > 0 || *k != "ok") {
                if flat(x) {
                    *out += &format!("{pad}{}: {}\n", clean(k), cell(x));
                } else {
                    *out += &format!("{pad}{}:\n", clean(k));
                    plain(x, depth + 1, out);
                }
            }
        }
        Value::Array(a) => {
            for x in a {
                let mut item = String::new();
                plain(x, depth + 1, &mut item);
                // The first field of an entry stands behind its dash.
                *out += &format!("{pad}- {}", item.trim_start());
            }
        }
        v => *out += &format!("{pad}{}\n", cell(v)),
    }
}

/// What a person must know about a kit file that was just written, and the
/// command that comes next.
fn kit_file(v: &Value, next: &str) -> String {
    let kit = cell(&v["kit"]);
    let who = if v["kitProtected"] == true {
        "Whoever has this file and its passphrase can read every file of the vault.\n\
         Without the passphrase the kit is useless: keep it, but not beside the kit."
    } else {
        "No passphrase protects it: whoever has this file can read every file of the vault."
    };
    format!(
        "The recovery kit is in {kit}\n{who}\n\
         Without the kit and without a paired device nobody can open the vault again.\n\
         Keep two copies away from this computer. Then prove that a copy works:\n  \
         {next} {}\n",
        quoted(&kit)
    )
}

/// A path as a shell reads it back.
fn quoted(path: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/._-+,@%".contains(c);
    if path.chars().all(plain) {
        path.into()
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

/// The line above a list that may be old.
fn away(v: &Value) -> String {
    if v["away"] == true {
        format!(
            "The service is not reachable. This is revision {}, the last one that this device \
             has seen.\n",
            cell(&v["revision"])
        )
    } else {
        String::new()
    }
}

fn imported(v: &Value) -> String {
    let n = |x: &Value| x.as_u64().unwrap_or(0);
    let h = &v["holds"];
    let mut t = match v["state"].as_str().unwrap_or("") {
        "reading" => "The old vault is read and checked.".to_string(),
        "checked" => "The old vault opens. `drive import-recovered resume` brings it in.".into(),
        "waitingForVault" => {
            "The old vault opens. The import goes on when `drive create-vault` made the new one."
                .into()
        }
        "importing" => "The import goes on.".into(),
        "paused" => "The import is paused. `drive import-recovered resume` goes on.".into(),
        "waitingForNetwork" => format!("The import waits and tries again: {}", cell(&v["reason"])),
        "needsPassphrase" => "The import needs the passphrase of the old kit: \
                              `drive import-recovered resume`."
            .into(),
        "needsKeys" => "The import needs the credentials of the bucket again: \
                        `drive import-recovered resume --source ...`."
            .into(),
        "locked" => "The import goes on when the vault is unlocked.".into(),
        "complete" if n(&v["problemCount"]) > 0 => {
            "The import is done, but not everything came along.".into()
        }
        "complete" => "The import is done. Everything came along.".into(),
        "canceled" => "The import was canceled. What came before stays in the vault.".into(),
        _ => format!("The import stopped: {}", cell(&v["reason"])),
    };
    t.push('\n');
    if h.is_object() {
        t += &format!(
            "Old vault, state of {}: {}, {}, {} with {}.\n",
            when(&h["at"]),
            count(n(&h["folders"]), "folder"),
            count(n(&h["files"]), "file"),
            count(n(&h["versions"]), "version"),
            bytes(&h["bytes"])
        );
        if n(&h["trashLeft"]) > 0 {
            t += &format!(
                "Its trash stays behind: {}.\n",
                count(n(&h["trashLeft"]), "item")
            );
        }
        for f in h["findings"].as_array().into_iter().flatten() {
            t += &format!("found in the old vault: {}\n", cell(f));
        }
        t += &format!(
            "Done: {} of {}, {} of {}.\n",
            n(&v["versionsDone"]),
            count(n(&v["versions"]), "version"),
            bytes(&v["bytesDone"]),
            bytes(&v["bytes"])
        );
    }
    for p in v["problems"].as_array().into_iter().flatten() {
        let current = match p["current"] == true {
            true => " (the CURRENT version)",
            false => "",
        };
        t += &format!(
            "left out {}, revision {}{current}: {}\n",
            cell(&p["path"]),
            cell(&p["revision"]),
            cell(&p["reason"])
        );
    }
    t
}

/// What `drive watch` said last, so that it says each thing once.
#[derive(Default)]
pub struct Watched {
    state: String,
    jobs: HashMap<i64, String>,
}

impl Watched {
    /// The lines for an event: what a person can act on, not each step of
    /// the progress.
    pub fn words(&mut self, event: &Value) -> String {
        if event["event"] == "state" {
            let v = &event["state"];
            let now = match (&v["vault"], &v["locked"], &v["online"]) {
                (Value::Null, ..) => "There is no vault on this computer.".into(),
                (_, Value::Bool(true), _) => "The device is locked.".into(),
                (.., Value::Bool(true)) => format!("Online, at revision {}.", cell(&v["head"])),
                _ => "The service does not answer.".to_string(),
            };
            let now = match v["securityWarning"].as_str() {
                Some(w) => format!("{now} WARNING: {}", clean(w)),
                None => now,
            };
            if self.state == now {
                return String::new();
            }
            self.state = now;
            return format!("{}\n", self.state);
        }
        for id in event["gone"].as_array().into_iter().flatten() {
            self.jobs.remove(&id.as_i64().unwrap_or(0));
        }
        let mut out = String::new();
        for j in event["jobs"].as_array().into_iter().flatten() {
            let id = j["job"].as_i64().unwrap_or(0);
            let mut now = format!("{} {}", cell(&j["direction"]), cell(&j["state"]));
            if let Some(why) = j["reason"].as_str().filter(|r| !r.is_empty()) {
                now += &format!(": {}", clean(why));
            }
            if self.jobs.get(&id) == Some(&now) {
                continue;
            }
            let name = j["name"].as_str().map(clean).unwrap_or_default();
            out += &format!("Job {id} {name}: {now}\n");
            self.jobs.insert(id, now);
        }
        out
    }
}

/// The account at the service, its space, its vaults and its own storage.
fn account(v: &Value) -> String {
    let hosted = v["hosted"] == true;
    let mut out = match v["state"].as_str() {
        Some("none") if hosted => {
            return "This account has no storage at the service. With the code of an invitation, \
                    `drive account accept` opens it. A shared folder needs none.\n"
                .into()
        }
        Some("suspended") => "The account is suspended by the administrator of the service. You \
                              read, download and export as before; nothing new is stored.\n"
            .into(),
        Some("closing") => format!(
            "The account closes after {}: its vaults are deleted then. Until that day you read \
             and export, and `drive account reopen` takes it back.\n",
            when(&v["closing"]["after"])
        ),
        _ => String::new(),
    };
    out += &match v["quotaBytes"].as_u64() {
        Some(all) => format!("{} of {} used.\n", bytes(&v["usedBytes"]), size(all)),
        None => format!("{} used.\n", bytes(&v["usedBytes"])),
    };
    out += &list(
        &v["vaults"],
        "The account has no vault.",
        &[
            "VAULT",
            "KIND",
            "STORED",
            "REVISION",
            "OTHER PEOPLE",
            "COPY OF YOURS UP TO",
        ],
        |a| {
            vec![
                match a["name"].as_str() {
                    Some(n) => clean(n),
                    None => cell(&a["vaultId"]).chars().take(12).collect(),
                },
                if a["shared"] == true {
                    "shared folder"
                } else {
                    "vault"
                }
                .into(),
                bytes(&a["storedBytes"]),
                cell(&a["head"]),
                cell(&a["people"]),
                cell(&a["independent"]["number"]),
            ]
        },
    );
    let s = &v["storage"];
    if s.is_object() {
        let folder = cell(&s["prefix"]);
        out += &format!(
            "Your own storage: {}{}{} at {}, {}.\n",
            cell(&s["bucket"]),
            if folder.is_empty() { "" } else { "/" },
            folder,
            cell(&s["endpoint"]),
            match (s["kind"].as_str(), s["whole"] == true) {
                (Some("bucket"), true) => "where a change has to be before it counts as saved",
                (Some("bucket"), false) => "which is filled now and counts when it has everything",
                _ => "a mirror",
            }
        );
        out += &match (s["lag"].as_u64(), s["pendingBytes"].as_u64()) {
            (Some(0), Some(0)) => "It holds every saved change.\n".into(),
            _ => format!(
                "{} revisions and {} are still to be copied.\n",
                s["lag"],
                bytes(&s["pendingBytes"])
            ),
        };
        if let Some(why) = s["problem"].as_str() {
            out += &format!(
                "WARNING: it fails since {}: {}\n",
                when(&s["failingSince"]),
                clean(why)
            );
        }
    } else if hosted {
        out += "Only the provider has the files. `drive account export FOLDER` writes a copy that \
                your kit opens.\n";
        if v["storageOffered"] == true {
            out += "`drive account storage set` gives the service a bucket of yours.\n";
        }
    }
    if v["administrator"] == true {
        out += "This account is an administrator; the console is at /console in the web app.\n";
    }
    out
}

/// How far the export of the account is, or how it ended.
fn account_export(v: &Value) -> String {
    let there = format!(
        "{} files with {} are in {}",
        v["files"],
        bytes(&v["bytes"]),
        cell(&v["to"])
    );
    match v["state"].as_str() {
        Some("running") => format!("The export runs: {there}.\n"),
        Some("complete") => format!(
            "The export is complete: {there}, {} of them new.\n\
             `drive-recover` restores from that folder with your kit alone. `drive access add` \
             with it as the source lets this computer check that.\n",
            v["fetched"]
        ),
        Some("incomplete") => {
            let lost = v["lostFiles"].as_array().into_iter().flatten().map(cell);
            format!(
                "WARNING: the service lost {} files, so the export misses them: {}.\n{there}.\n",
                v["lost"],
                lost.collect::<Vec<_>>().join(", ")
            )
        }
        Some("stopped") => format!(
            "The export stopped: {}.\n{there}. The same command goes on.\n",
            clean(&refusal(v["problem"].as_str().unwrap_or("")))
        ),
        _ => "No export ran since the drive started.\n".into(),
    }
}

/// How the vault is deployed and what its recovery depends on.
fn deployment(v: &Value) -> String {
    let mut out = match (v["title"].as_str(), v["profile"].as_str()) {
        (Some(t), _) => format!("{t}. {}\n", cell(&v["guarantee"])),
        (_, Some(id)) => format!(
            "The deployment {} was chosen with a newer version of the drive.\n",
            clean(id)
        ),
        _ => "Nobody chose yet how this vault is deployed.\n".into(),
    };
    if v["differs"] == true {
        out += "WARNING: the service keeps the files in another kind of storage than that.\n";
    }
    if v["independent"] == true {
        out += "A way to the storage without the service passed its check on this computer.\n";
    } else {
        out += &format!("{}\n", cell(&v["depends"]));
        out += "`drive access add` gives this computer a way of your own, and `drive drill` \
                practises with it.\n";
    }
    if v["waits"] == true {
        out += "Choose and agree with `drive profile PROFILE`:\n";
        for c in v["choices"].as_array().into_iter().flatten() {
            if c["fits"] == true {
                out += &format!("  {}: {}\n", cell(&c["id"]), cell(&c["guarantee"]));
            }
        }
    }
    out
}

/// How a recovery drill ended: what it proved, and what it did not.
fn drill(v: &Value) -> String {
    if v["running"] == true {
        return format!(
            "A recovery drill runs: {} of {} restored.\n",
            bytes(&v["bytesDone"]),
            bytes(&v["bytes"])
        );
    }
    let l = &v["last"];
    if l.is_null() {
        return "There was no recovery drill on this computer yet. `drive drill KIT` starts one.\n"
            .into();
    }
    let n = |k: &str| l[k].as_u64().unwrap_or(0);
    let (at, path) = (when(&l["at"]), cell(&l["path"]));
    if l["passed"] != true {
        let mut out = format!("RECOVERY DRILL FAILED at {at}, reading {path}:\n");
        for p in l["problems"].as_array().into_iter().flatten() {
            out += &format!("  {}\n", cell(p));
        }
        return out
            + "Until a drill passes, do not count on this kit together with this storage.\n";
    }
    let mut out = format!(
        "The recovery drill passed at {at}. The kit alone restored {} of {} ({}) from {path}, and \
         they are what this computer verified. It is a sample: the other files were not read.\n",
        n("files"),
        count(n("vaultFiles"), "file"),
        bytes(&l["bytes"]),
    );
    if n("rootHead") < n("head") {
        out += &format!(
            "This storage is behind: it ends at revision {}, and the vault was at {}.\n",
            n("rootHead"),
            n("head")
        );
    }
    out
}

fn restored(v: &Value) -> String {
    let n = |x: &Value| x.as_u64().unwrap_or(0);
    let h = &v["holds"];
    let state = v["state"].as_str().unwrap_or("");
    let to = cell(&v["destination"]);
    let mut t = match state {
        "reading" => "The vault is read and checked.".to_string(),
        "checked" => "This is what the vault holds. Nothing was written. \
                      `drive restore-recovered resume --output DIR` restores it."
            .into(),
        "needsBranch" => "The history has several branches. Choose one: \
                          `drive restore-recovered resume --output DIR --branch DIGEST`."
            .into(),
        "restoring" => format!("The restore into {to} goes on."),
        "paused" => "The restore is paused. `drive restore-recovered resume` goes on.".into(),
        "needsPassphrase" => "The restore needs the passphrase of the kit: \
                              `drive restore-recovered resume`."
            .into(),
        "needsKeys" => "The restore needs the credentials of the bucket again: \
                        `drive restore-recovered resume --source ...`."
            .into(),
        "waitingForStorage" => format!("The restore waits and tries again: {}", cell(&v["reason"])),
        "complete" => format!("Everything was restored into {to}."),
        "incomplete" => format!(
            "The restore into {to} ended, and it is not complete. \
             `drive restore-recovered resume` tries again."
        ),
        "canceled" => format!("The restore was canceled. The files that are whole stay in {to}."),
        _ => format!("The restore stopped: {}", cell(&v["reason"])),
    };
    t.push('\n');
    if h.is_object() {
        t += &format!(
            "vault {} at revision {}, state of {}\n",
            cell(&h["vault"]),
            cell(&h["revision"]),
            when(&h["at"])
        );
        t += &format!("freshness: {}\n", cell(&h["freshness"]));
    }
    for b in v["branches"].as_array().into_iter().flatten() {
        t += &format!(
            "branch {}: revision {} of {}, apart since revision {}\n",
            cell(&b["branch"]),
            cell(&b["revision"]),
            when(&b["at"]),
            cell(&b["from"])
        );
    }
    if state == "checked" {
        t += &format!(
            "{}, {} and {} with earlier versions, {} in all",
            count(n(&h["folders"]), "folder"),
            count(n(&h["files"]), "file"),
            n(&h["versions"]),
            bytes(&h["bytes"])
        );
        if v["free"].is_u64() {
            t += &format!("; {} are free", bytes(&v["free"]));
        }
        t += ".\nThe content was not read: damage inside of a file shows in the restore.\n";
    } else if n(&v["files"]) > 0 {
        t += &format!(
            "Done: {} of {}, {} of {}.\n",
            n(&v["filesDone"]),
            count(n(&v["files"]), "file"),
            bytes(&v["bytesDone"]),
            bytes(&v["bytes"])
        );
    }
    if n(&v["trashLeft"]) > 0 {
        t += &format!(
            "Not restored from the trash: {}; --include-trash does that.\n",
            count(n(&v["trashLeft"]), "item")
        );
    }
    if v["outcome"].is_object() {
        t += &format!("outcome: {}\n", cell(&v["outcome"]["name"]));
    }
    for p in v["problems"].as_array().into_iter().flatten() {
        t += &format!("  - {}: {}\n", cell(&p["outcome"]), cell(&p["reason"]));
    }
    for x in v["notRestored"].as_array().into_iter().flatten() {
        t += &format!("  not restored: {}\n", cell(x));
    }
    t
}

fn compared(v: &Value) -> String {
    let mut t = String::new();
    for d in v["differences"].as_array().into_iter().flatten() {
        let path = cell(&d["path"]);
        t += &match d["what"].as_str().unwrap_or("") {
            "onlyHere" => format!("only here:       {path}\n"),
            "onlyInVault" => format!("only in vault:   {path}\n"),
            "kind" => format!("file and folder: {path}\n"),
            "size" => format!(
                "other size:      {path} ({} here, {} in the vault)\n",
                bytes(&d["here"]),
                bytes(&d["vault"])
            ),
            "content" => format!("other content:   {path}\n"),
            "leftOut" => format!("cannot come:     {path}: {}\n", cell(&d["reason"])),
            _ => format!("unreadable:      {path}: {}\n", cell(&d["reason"])),
        };
    }
    let n = |k: &str| v[k].as_u64().unwrap_or(0);
    t += &match v["differences"].as_array().map_or(0, Vec::len) as u64 {
        0 => "No difference. ".to_string(),
        d => format!("{}. ", count(d, "difference")),
    };
    t += &format!(
        "{} and {} are the same{} ({}).\n",
        count(n("files"), "file"),
        count(n("folders"), "folder"),
        if v["full"] == true {
            ", byte for byte"
        } else {
            " by name and size"
        },
        bytes(&v["bytes"])
    );
    if v["full"] != true {
        if n("otherTimes") > 0 {
            t += &format!("Other time: {}. ", count(n("otherTimes"), "file"));
        }
        t += "The content was not compared; --full does that.\n";
    }
    if v["transfers"] == true {
        t += "Transfers are not finished yet: compare again when `drive jobs` shows none.\n";
    }
    t
}

/// How many earlier versions the vault keeps, in words.
fn rule(r: &Value) -> String {
    let n = r["n"].as_u64().unwrap_or(0);
    match r["keep"].as_str() {
        Some("last") => format!("the last {} of each file", count(n, "version")),
        Some("days") => format!(
            "earlier versions for {} after they are replaced",
            count(n, "day")
        ),
        _ => "all versions".into(),
    }
}

/// The text of the answer to an operation.
pub fn answer(op: &str, v: &Value) -> String {
    match op {
        "status" => status(v),
        "coverage" => storage(v),
        "folder-placement" => {
            let list = |v: &Value| {
                let ids = v.as_array().into_iter().flatten().map(cell);
                ids.collect::<Vec<_>>().join(", then ")
            };
            let mut out = match (list(&v["targets"]), v["from"].as_str()) {
                (l, _) if l.is_empty() => {
                    "New files go where the service has room; no folder names a storage.\n".into()
                }
                (l, Some(from)) => {
                    format!("New files go to {l}, as the folder {} says.\n", clean(from))
                }
                (l, None) => format!("New files go to {l}.\n"),
            };
            out += match v["spread"].as_bool() {
                Some(false) => {
                    "This has no effect now: the service keeps every file at every storage.\n"
                }
                _ => "Files that are there stay where they are. A storage that is full gives way to another.\n",
            };
            out
        }
        "ls" => {
            away(v)
                + &list(
                    &v["entries"],
                    "The folder is empty.",
                    &["KIND", "SIZE", "CHANGED", "VERSIONS", "NAME"],
                    |e| {
                        let file = e["kind"] == "file";
                        vec![
                            cell(&e["kind"]),
                            bytes(&e["size"]),
                            when(&e["at"]),
                            if file {
                                cell(&e["versions"])
                            } else {
                                "-".into()
                            },
                            cell(&e["name"]),
                        ]
                    },
                )
        }
        "search" => {
            let mut t = list(
                &v["results"],
                "Nothing was found.",
                &["KIND", "PATH"],
                |r| {
                    let gone = if r["trashed"] == true {
                        " (in the trash)"
                    } else {
                        ""
                    };
                    let within = match r["within"].as_str() {
                        Some("text") => " (in its text)".to_string(),
                        Some(field) => format!(" (in its {})", clean(field)),
                        None => String::new(),
                    };
                    vec![cell(&r["kind"]), cell(&r["path"]) + &within + gone]
                },
            );
            let shown = v["results"].as_array().map_or(0, Vec::len) as u64;
            if v["total"].as_u64().is_some_and(|f| f > shown) {
                t += &format!("{shown} of {} are shown.\n", v["total"]);
            }
            let c = &v["coverage"]["content"];
            if c["indexed"] != c["covered"] || v["index"]["reading"] == true {
                t += &indexed(v);
            }
            t
        }
        "index" => indexed(v),
        "uploading" => list(
            &v["uploading"],
            "No preview of an upload into this folder.",
            &["STATE", "SIZE", "FROM", "NAME"],
            |u| {
                vec![
                    "not saved yet".into(),
                    bytes(&u["size"]),
                    cell(&u["from"]),
                    cell(&u["name"]),
                ]
            },
        ),
        "jobs" => {
            let mut t = list(
                &v["jobs"],
                "There are no jobs.",
                &["JOB", "STATE", "DONE", "NAME"],
                |j| {
                    let mut done =
                        format!("{} of {}", bytes(&j["confirmedBytes"]), bytes(&j["size"]));
                    // A large part counts only when all of it arrived.
                    if let Some(n) = j["bytesPerSecond"].as_u64().filter(|n| *n > 0) {
                        done += &format!(", {} per second", size(n));
                    }
                    vec![
                        cell(&j["job"]),
                        cell(&j["state"]),
                        done,
                        match &j["name"] {
                            Value::Null => "(locked)".into(),
                            n => cell(n),
                        } + &reason(j)
                            + &match &j["conflict"] {
                                Value::Null => String::new(),
                                n => format!(
                                    " (another device changed it meanwhile; this one is {})",
                                    cell(n)
                                ),
                            },
                    ]
                },
            );
            for j in v["jobs"].as_array().into_iter().flatten() {
                if let Some(at) = j["expiresAt"].as_u64() {
                    t += &format!(
                        "Job {} keeps what was sent until {}; after that it starts over.\n",
                        cell(&j["job"]),
                        time(at)
                    );
                }
                if let Some(what) = j["incident"].as_str() {
                    t += &format!("Job {}: {}.\n", cell(&j["job"]), clean(what));
                }
            }
            let blocked = |j: &Value| j["state"] == "blocked";
            if v["jobs"].as_array().is_some_and(|l| l.iter().any(blocked)) {
                t += "A blocked job waits for you. When its reason is gone: `drive resume JOB`. \
                      To another folder: `drive redirect JOB --to FOLDER`. To give it up: \
                      `drive cancel JOB`.\n";
            }
            t
        }
        "devices" => list(
            &v["devices"],
            "There are no devices.",
            &["DEVICE", "STATE", "LAST USE", "MAY", "NAME"],
            |d| {
                let here = if d["thisDevice"] == true {
                    " (this device)"
                } else {
                    ""
                };
                vec![
                    cell(&d["device"]),
                    cell(&d["state"]),
                    when(&d["lastSeen"]),
                    access(&cell(&d["capabilities"])),
                    cell(&d["label"]) + here,
                ]
            },
        ),
        "worker" => {
            let name = cell(&v["label"]);
            match v["order"]["mode"].as_str() {
                Some(m) => {
                    format!("{name} is ordered to {m}. `drive worker` shows when it follows.\n")
                }
                None => worker(&v["worker"])
                    .unwrap_or_else(|| format!("{name} has not reported as a worker.\n")),
            }
        }
        "pairings" => list(
            &v["pairings"],
            "No device asks to join.",
            &["REQUEST", "UNTIL", "PLATFORM", "ASKS FOR"],
            |p| {
                vec![
                    cell(&p["request"]),
                    when(&p["expiresAt"]),
                    cell(&p["platform"]),
                    access(&cell(&p["capabilities"])),
                ]
            },
        ),
        "share-list" => {
            let mut out = list(
                &v["shared"],
                "There is no shared folder on this computer.",
                &["NAME", "ROLE", "STATE", "FOLDER"],
                |f| {
                    vec![
                        cell(&f["name"]),
                        if f["mine"] == true {
                            "yours".into()
                        } else {
                            cell(&f["role"])
                        },
                        share_state(f),
                        cell(&f["vault"]),
                    ]
                },
            );
            if let Some(p) = v["problem"].as_str() {
                out += &format!("The shared folders are closed: {}.\n", clean(p));
            }
            out
        }
        "share-people" => list(
            &v["people"],
            "Nobody else has access to this folder.",
            &["NAME", "ROLE", "STATE", "DEVICES", "PERSON"],
            |p| {
                let devices = p["devices"].as_array().into_iter().flatten();
                let devices: Vec<String> = devices.map(|d| cell(&d["label"])).collect();
                vec![
                    cell(&p["name"]),
                    cell(&p["role"]),
                    if p["mustRemove"] == true {
                        "left: remove the devices".into()
                    } else {
                        cell(&p["state"])
                    },
                    if devices.is_empty() {
                        "-".into()
                    } else {
                        devices.join(", ")
                    },
                    cell(&p["member"]),
                ]
            },
        ),
        "share-offers" => list(
            &v["offers"],
            "Your account has no shared folder that is not on this computer.",
            &["FOLDER", "ROLE"],
            |o| vec![cell(&o["vault"]), cell(&o["role"])],
        ),
        "share-move-plan" => {
            let n = |k: &str| v[k].as_u64().unwrap_or(0);
            let mut out = format!(
                "{}, {} and {} go to {}. {}\n",
                count(n("files"), "file"),
                count(n("folders"), "folder"),
                bytes(&v["bytes"]),
                match v["destination"].as_str() {
                    Some(d) => clean(d),
                    None => "your vault".into(),
                },
                cell(&v["note"])
            );
            for g in v["gains"].as_array().into_iter().flatten() {
                out += &format!(
                    "Gains access: {} ({})\n",
                    cell(&g["name"]),
                    cell(&g["role"])
                );
            }
            out
        }
        "share-moves" => list(
            &v["moves"],
            "There is no move.",
            &["MOVE", "STATE", "FILES", "WHAT", "NOTE"],
            |m| {
                vec![
                    cell(&m["move"]),
                    cell(&m["state"]),
                    format!("{} of {}", m["filesDone"], m["files"]),
                    cell(&m["title"]),
                    match (m["reason"].as_str(), m["both"] == true) {
                        (Some(r), true) => {
                            format!("{}; some files are in both places", clean(r))
                        }
                        (Some(r), false) => clean(r),
                        (None, true) => "some files are in both places".into(),
                        _ => "-".into(),
                    },
                ]
            },
        ),
        "vaults" => list(
            &v["vaults"],
            "No vault is set aside.",
            &["ID", "SET ASIDE", "SERVICE", "VAULT"],
            |k| {
                vec![
                    cell(&k["id"]),
                    when(&k["at"]),
                    cell(&k["service"]),
                    cell(&k["vault"]),
                ]
            },
        ),
        "drill" => drill(v),
        "profile" => deployment(v),
        "account" => account(v),
        "account-export" => account_export(v),
        "access-list" | "access-check" => {
            let l = if op == "access-list" {
                &v["paths"]
            } else {
                &v["checks"]
            };
            list(
                l,
                "There is no independent read path.",
                &["NAME", "LAST CHECK", "RESULT", "SOURCE"],
                |p| {
                    let c = &p["lastCheck"];
                    let result = match (&c["passed"], c["problem"].as_str()) {
                        (Value::Bool(true), _) if c["missing"].as_u64() > Some(0) => {
                            "holds a part of the files".into()
                        }
                        (Value::Bool(true), _) => "passed".into(),
                        (Value::Bool(false), Some(e)) => format!("failed: {}", clean(e)),
                        (Value::Bool(false), None) => "failed".into(),
                        _ => "not checked".into(),
                    };
                    vec![cell(&p["name"]), when(&c["at"]), result, cell(&p["source"])]
                },
            ) + &match (&v["together"]["passed"], v["together"]["missing"].as_u64()) {
                (Value::Bool(true), Some(0)) => format!(
                    "All read paths together have everything up to revision {}.\n",
                    v["together"]["covered"]
                ),
                (Value::Bool(_), _) => {
                    "All read paths together do not have everything. Add a read path \
                     for each storage.\n"
                        .into()
                }
                _ => String::new(),
            }
        }
        "versions" => list(
            &v["versions"],
            "The file has no versions.",
            &["REVISION", "TIME", "SIZE", "DEVICE", ""],
            |x| {
                let what = if x["purged"] == true {
                    "purged"
                } else if x["current"] == true {
                    "current"
                } else {
                    ""
                };
                vec![
                    cell(&x["revision"]),
                    when(&x["at"]),
                    bytes(&x["size"]),
                    cell(&x["device"]),
                    match x["imported"]["at"].as_u64() {
                        Some(_) => format!("{what} imported, from {}", when(&x["imported"]["at"]))
                            .trim_start()
                            .into(),
                        None => what.into(),
                    },
                ]
            },
        ),
        "trash-list" => list(
            &v["items"],
            "The trash is empty.",
            &["KIND", "SIZE", "IN TRASH SINCE", "DAYS LEFT", "PATH"],
            |x| {
                let from = clean(x["from"].as_str().unwrap_or(""));
                vec![
                    cell(&x["kind"]),
                    bytes(&x["size"]),
                    when(&x["at"]),
                    cell(&x["daysLeft"]),
                    format!("{}/{}", from.trim_end_matches('/'), cell(&x["name"])),
                ]
            },
        ),
        "gc-plan" if v["preview"] == true => {
            let mut t = list(
                &v["expiring"],
                "Nothing in the trash is past its time.",
                &["KIND", "SIZE", "IN TRASH SINCE", "PATH"],
                |x| {
                    vec![
                        cell(&x["kind"]),
                        bytes(&x["bytes"]),
                        when(&x["at"]),
                        cell(&x["path"]),
                    ]
                },
            );
            t += &format!(
                "This gives back {} of storage in {} objects.\n\
                 Nothing was changed. With --yes the listed items lose their history forever.\n",
                bytes(&v["bytes"]),
                cell(&v["objects"])
            );
            t
        }
        "import" if v["dryRun"] == true => {
            let mut t = String::new();
            let n = |k: &str| v[k].as_u64().unwrap_or(0);
            if n("new") + n("changed") > 0 {
                t += &list(&v["files"], "", &["", "SIZE", "PATH"], |x| {
                    vec![cell(&x["what"]), bytes(&x["size"]), cell(&x["path"])]
                });
                let shown = v["files"].as_array().map_or(0, Vec::len) as u64;
                let more = (n("new") + n("changed")).saturating_sub(shown);
                if more > 0 {
                    t += &format!("and {}\n", count(more, "more file"));
                }
            }
            t += left_out(v).trim_start();
            if !t.is_empty() && !t.ends_with('\n') {
                t.push('\n');
            }
            t + &format!(
                "It would send {} new and {} changed ({}), make {}, and leave out {} that the \
                 vault has already.\nNothing was changed. Share links and earlier versions of \
                 the old place do not come along.\n",
                count(n("new"), "file"),
                n("changed"),
                bytes(&v["bytes"]),
                count(n("folders"), "folder"),
                count(n("unchanged"), "file"),
            )
        }
        "compare" => compared(v),
        "import-status" => imported(v),
        "restore-status" => restored(v),
        "version-limit" if v["list"].is_array() => {
            let rule = rule(&v["rule"]);
            if v["rule"]["keep"] == "all" {
                return format!("The vault keeps {rule}.\n");
            }
            if v["versions"] == 0 {
                let t = format!("The vault keeps {rule}. No version is beyond that now.\n");
                return match v["waits"] == true {
                    true => t + "The rule waits until `drive version-limit confirm`.\n",
                    false => t,
                };
            }
            let mut t = list(&v["list"], "", &["VERSIONS", "SIZE", "PATH"], |x| {
                let n = x["versions"].as_array().map_or(0, Vec::len);
                vec![n.to_string(), bytes(&x["bytes"]), cell(&x["path"])]
            });
            let shown = v["list"].as_array().map_or(0, Vec::len) as u64;
            let files = v["files"].as_u64().unwrap_or(0);
            if files > shown {
                t += &format!("and {} more\n", count(files - shown, "file"));
            }
            let what = count(v["versions"].as_u64().unwrap_or(0), "earlier version");
            t += &format!(
                "The vault keeps {rule}. {what} ({}) beyond that ",
                bytes(&v["bytes"])
            );
            t += match v["waits"] == true {
                true => {
                    "would be deleted forever.\nNothing goes before \
                         `drive version-limit confirm`.\n"
                }
                false => "will go by itself.\n",
            };
            if let Some(days) = v["staysDays"].as_u64() {
                t += &format!(
                    "Without a confirmation, each stays at least {} after it was replaced.\n",
                    count(days, "day")
                );
            }
            t
        }
        "gc-list" => {
            let mut t = list(
                &v["plans"],
                "There is no deletion plan.",
                &["PLAN", "STATE", "NOT BEFORE", "DELETED", "REASON"],
                |p| {
                    vec![
                        cell(&p["planId"]),
                        cell(&p["state"]),
                        when(&p["executeAfter"]),
                        cell(&p["deleted"]),
                        cell(&p["reason"]),
                    ]
                },
            );
            if let Some(why) = v["halted"].as_str() {
                t += &format!("Deletion is halted: {}\n", clean(why));
            }
            if v["automatic"]["limitWaits"] == true {
                t += "The rule for earlier versions waits for you: `drive version-limit` shows it.\n";
            }
            t
        }
        "create-vault" => {
            let vault = cell(&v["vault"]);
            let mut t = if v["pending"] == true {
                format!(
                    "The vault {vault} is made, but the service has not stored its first record yet.\n\
                     Wait a minute, then run `drive test-kit`: it says when the kit can be relied on.\n\n"
                )
            } else {
                format!("The vault {vault} is ready to use.\n\n")
            };
            t += &kit_file(v, "drive test-kit");
            if v["profileWaits"] == true {
                t += "\nChoose how the vault is deployed, and see what its recovery depends on: \
                      `drive profile`\n";
            }
            if let Some(why) = v["nameProblem"].as_str() {
                t += &format!("\nIts name was not saved: {}\n", clean(why));
            }
            if let Some(why) = v["keyringProblem"].as_str() {
                t += &format!("\nThe keyring does not unlock it: {}\n", clean(why));
            }
            t
        }
        "recovery-key-begin" => {
            let mut t = String::new();
            if v["replaced"] == true {
                t +=
                    "The kit that was made before this one, and never used, is void: destroy it.\n";
            }
            t += "The new recovery key is not in use yet; the old kit still counts.\n\n";
            t + &kit_file(v, "drive recovery-key finish")
        }
        _ => sentence(op, v).map(|t| t + "\n").unwrap_or_else(|| {
            let mut out = String::new();
            plain(v, 0, &mut out);
            out
        }),
    }
}

/// `1 file`, `2 files`.
fn count(n: u64, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// `1 file is`, `2 files are`.
fn are(n: u64, what: &str) -> String {
    format!("{} {}", count(n, what), if n == 1 { "is" } else { "are" })
}

/// What was done, in words. None for an answer that has no words of its own.
fn sentence(op: &str, v: &Value) -> Option<String> {
    let keyring = |t: String| match v["keyringProblem"].as_str() {
        Some(why) => format!("{t}\nThe keyring does not unlock it: {}", clean(why)),
        None => t,
    };
    Some(match op {
        "sign-in" => "You are signed in. The files stay locked until you unlock them.".into(),
        "sign-out" => "You are signed out on this computer. The keys stay protected.".into(),
        "unlock" | "unlock-keyring" => match v["note"].as_str() {
            Some(why) if why.contains("the service is unreachable: ") => {
                "The device is unlocked. The service is not reachable; transfers wait for it."
                    .into()
            }
            Some(why) => format!("The device is unlocked, but: {}.", clean(&refusal(why))),
            None => "The device is unlocked.".into(),
        },
        "lock" => {
            let mut t = match v["waiting"].as_u64().unwrap_or(0) {
                0 => "The device is locked. No transfer waits.".to_string(),
                1 => "The device is locked. 1 transfer waits until you unlock it.".into(),
                n => format!("The device is locked. {n} transfers wait until you unlock it."),
            };
            t += &staged(v, "are sent after the unlock");
            t
        }
        "mount" => format!(
            "The vault is in {} now, and will be there after each unlock.",
            cell(&v["dir"])
        ),
        "sync-add" => format!(
            "{} and the folder of the vault are kept the same from now on. See `drive sync list`.",
            cell(&v["dir"])
        ),
        "sync-pause" => format!("{} is paused.", cell(&v["dir"])),
        "sync-resume" => format!("{} goes on.", cell(&v["dir"])),
        "sync-remove" => format!(
            "{} is not synchronized any more. The files of both sides stay.",
            cell(&v["dir"])
        ),
        "sync-rejoin" => format!(
            "{} begins again. Both sides are merged, and nothing is deleted by it.",
            cell(&v["dir"])
        ),
        "sync-approve" => format!("The files go to the trash: {}.", v["files"]),
        "sync-keep" => format!("The files come back: {}.", v["files"]),
        "sync-list" => syncs(v),
        "fetches" => fetches(v),
        "fetch-start" => format!(
            "The server downloads it. This computer can be off meanwhile; a device of the vault \
             saves the file when it is unlocked. `drive fetch wait {}` waits for it.",
            cell(&v["id"]).chars().take(8).collect::<String>()
        ),
        "unzip-start" => format!(
            "The server unzips it. This computer can be off meanwhile; a device of the vault \
             saves the files when it is unlocked. `drive fetch wait {}` waits for it.",
            cell(&v["id"]).chars().take(8).collect::<String>()
        ),
        "fetch-end" => "It is off the list, and nothing of it is kept.".into(),
        "unmount" => format!(
            "The vault is not in {} any more.{}",
            cell(&v["dir"]),
            staged(v, "are still sent")
        ),
        "change-passphrase" => keyring("The unlock passphrase is changed.".into()),
        "keyring" if v["keyring"] == true => "The keyring unlocks this device from now on.".into(),
        "screen-lock" if v["screenLock"] == true => {
            "The vault locks with the screen from now on.".into()
        }
        "screen-lock" => "The vault does not lock with the screen any more.".into(),
        "keyring" => "The keyring does not unlock this device any more.".into(),
        "tree" | "restoreItemVersion" | "restore-version" => {
            format!("Done, as revision {} of the vault.", cell(&v["revision"]))
        }
        "upload" | "import" => uploaded(v),
        "download" => downloaded(v),
        "verify" => {
            let what = format!("{} (revision {})", cell(&v["path"]), cell(&v["revision"]));
            match v["problem"].as_str() {
                Some(why) => format!("{what} is NOT whole: {}", clean(why)),
                None => format!(
                    "{what} is whole: all {} were read back and are right.",
                    bytes(&v["size"])
                ),
            }
        }
        "test-kit" => {
            "The kit works: it opened the vault and restored a test file by itself.".into()
        }
        "recovery-key-finish" => {
            "The new recovery key is in use, and its kit was tested. Older kits do not open what \
             comes from now on; destroy them."
                .into()
        }
        "recovery-key-cancel" => {
            "The new recovery key is given up. The kit that you had still counts; destroy the \
             file of the new one."
                .into()
        }
        "recovery-key" => match v["step"].as_str()? {
            "test" => "A new recovery key is made but not in use yet. Go on with \
                       `drive recovery-key finish KIT`, or give it up with \
                       `drive recovery-key cancel`."
                .into(),
            "cover" => format!(
                "A new recovery key is coming into use: it opens {} of {} keys. Go on with \
                 `drive recovery-key finish KIT`.",
                v["covered"],
                v["covered"].as_u64()? + v["outstanding"].as_u64()?
            ),
            _ => format!(
                "Recovery key {} is in use and opens every file. No change is open.",
                cell(&v["newest"])
            ),
        },
        "export-kit" => format!(
            "The recovery kit is in {}. Prove that it works: `drive test-kit KIT`.",
            cell(&v["kit"])
        ),
        "refresh-kit" => format!(
            "The renewed kit is in {}. The old file keeps working.",
            cell(&v["kit"])
        ),
        "limits" => format!(
            "{} At most {} at once.",
            limits(v),
            count(v["workers"].as_u64()?, "part")
        ),
        "priority" => format!("The priority of job {} is changed.", v["job"]),
        "snapshot" => format!(
            "A snapshot of revision {} is stored with every copy of the vault.",
            cell(&v["revision"])
        ),
        "history" if v["kind"] == "none" => format!(
            "The history is in order, up to revision {}. There is nothing to decide.",
            cell(&v["last"]["revision"])
        ),
        "send-keys" => match v["sent"].as_u64() {
            Some(0) => "The vault has no device to send keys to.".into(),
            _ => "The keys of the vault were sent again. The other devices take them at their next look.".into(),
        },
        "history-resolve" => format!(
            "The decision is signed. The vault goes on at revision {}.",
            cell(&v["head"])
        ),
        "version-limit" => format!(
            "The vault keeps {} from now on. {} deleted forever; the next cleanup gives the \
             storage back.",
            rule(&v["rule"]),
            match v["purged"].as_u64().unwrap_or(0) {
                1 => "1 earlier version is".into(),
                n => format!("{n} earlier versions are"),
            }
        ),
        "gc-plan" => {
            let gone = match v["expiredFromTrash"].as_u64() {
                Some(n) if n > 0 => {
                    format!("{} of the trash lost their history. ", count(n, "item"))
                }
                _ => String::new(),
            };
            match &v["plan"] {
                Value::Null => format!("{gone}No storage can be given back now."),
                p => {
                    format!(
                    "{gone}{} ({}) will be deleted after {}. `drive gc list` shows it, and until then \
                     `drive gc cancel {}` stops it.",
                    count(
                        p["report"]["delete"].as_array().map_or(0, Vec::len) as u64,
                        "stored object"
                    ),
                    bytes(&p["report"]["bytes"]),
                    when(&p["executeAfter"]),
                    cell(&p["planId"])
                )
                }
            }
        }
        "gc-cancel" => "The deletion plan is canceled. Nothing of it is deleted any more.".into(),
        "purge" => format!(
            "{}{} is deleted forever, in revision {} of the vault. `drive gc plan` gives the \
             storage back.",
            match v["version"].as_u64() {
                Some(r) => format!("The version of revision {r} of "),
                None => String::new(),
            },
            cell(&v["path"]),
            cell(&v["revision"])
        ),
        "empty-trash" => match v["purged"].as_u64()? {
            0 => "The trash is empty already.".into(),
            n => format!(
                "{} deleted forever. `drive gc plan` gives the storage back.",
                are(n, "item")
            ),
        },
        "pair" => format!(
            "This device asks to join. Its code is {code}\n\
             On a device with full access, before {}, run:\n  \
             drive approve {} --code {} --label NAME\n\
             Compare the code with the one above. Then run here:\n  drive pair-wait",
            when(&v["expiresAt"]),
            cell(&v["request"]),
            quoted(&cell(&v["fingerprint"])),
            code = cell(&v["fingerprint"]),
        ),
        "pair-status" => match v["state"].as_str()? {
            "paired" => keyring("This device is paired and unlocked.".into()),
            "pending" => {
                let why = v["problem"].as_str().map(refusal);
                let why = why.map_or(String::new(), |w| format!(" ({})", clean(&w)));
                format!(
                    "Nobody has approved this device yet{why}. The request ends at {}.",
                    when(&v["expiresAt"])
                )
            }
            other => format!("The request is {}. This device did not join.", clean(other)),
        },
        "share-create" => {
            let mut t = format!(
                "The shared folder {} is ready. Only you have access: invite people with \
                 `drive share invite`.",
                cell(&v["name"])
            );
            if v["move"].is_string() {
                t += " Its files are on their way: see `drive share moves`.";
            }
            if let Some(e) = v["kitProblem"].as_str() {
                t += &format!(
                    "\nIts recovery key is not in your own vault yet, and nobody can be invited \
                     until it is: {}",
                    clean(e)
                );
            }
            if let Some(e) = v["nameProblem"].as_str() {
                t += &format!("\nIts name was not saved: {}", clean(e));
            }
            t
        }
        "share-invite" => format!(
            "Give this code to the person, not through the service. It works once, until {}:\n{}\n\
             They sign in at {} and run `drive share join CODE`. Then approve their device here.",
            when(&v["expiresAt"]),
            cell(&v["code"]),
            cell(&v["service"])
        ),
        "share-join" => {
            let mut t = format!(
                "This device asks to join. Its code is {code}\n\
                 Tell it to the owner of the folder, who types it before {}:\n  \
                 drive --in FOLDER approve {} --code {} --label NAME",
                when(&v["expiresAt"]),
                cell(&v["request"]),
                quoted(&cell(&v["fingerprint"])),
                code = cell(&v["fingerprint"]),
            );
            if let Some(n) = v["notice"].as_str() {
                t += &format!("\nNote: {}.", clean(n));
            }
            t
        }
        "share-joined" => format!(
            "This device is in the shared folder {}. Use it with `drive --in FOLDER ...`.",
            cell(&v["name"])
        ),
        "share-remove" => format!(
            "The person is removed; {} lost access. Files that they downloaded stay with them.",
            count(v["devices"].as_u64()?, "device")
        ),
        "share-leave" => "You left the folder. Its keys and jobs are gone from this computer.".into(),
        "share-forget" => "The folder is off the list.".into(),
        "share-told" => "Noted. You can put files into this folder now.".into(),
        "share-recovery-key" => "The new recovery key is in use. Its kit is in your own vault, \
                                 beside the earlier one."
            .into(),
        "share-move" => "The move is on its way: see `drive share moves`.".into(),
        "move-change" => match v["state"].as_str() {
            None => "The move is off the list.".into(),
            Some("moving") => "The move goes on.".into(),
            Some(_) => "The move is canceled. The source stays where it is, and copies that \
                        were made stay at the destination."
                .into(),
        },
        "approve" if v["person"] == true => {
            "The device is approved, with the role of the invitation.".into()
        }
        "approve" => format!(
            "The device is approved and may: {}.",
            access(&cell(&v["capabilities"]))
        ),
        "reject" => "The request is rejected. The device gets nothing.".into(),
        "revoke" => "The device is removed. It gets nothing from the vault any more; what it \
                     has already read it can keep."
            .into(),
        "owner" => "This device has full access now.".into(),
        "switch-vault" => match v["vault"].as_str() {
            None => "The vault is set aside. `drive vaults` lists it, and `drive use-vault` \
                     brings it back."
                .into(),
            Some(id) => format!(
                "The vault {} at {} is in use{}.",
                clean(id),
                cell(&v["service"]),
                if v["locked"] == true {
                    " and locked"
                } else {
                    ""
                }
            ),
        },
        "forget-jobs" => format!(
            "{} taken off the list.",
            are(v["forgotten"].as_u64()?, "ended job")
        ),
        "pause" => format!("{} paused.", jobs(v["paused"].as_u64()?)),
        "resume" | "restart" if v["resumed"].is_u64() => {
            format!("{} on.", jobs_go(v["resumed"].as_u64()?))
        }
        "cancel" => format!("Job {} is canceled.", v["canceled"]),
        "make-previews" => {
            let n = |k: &str| v[k].as_u64().unwrap_or(0);
            let mut t = format!(
                "{} and {}: {} ready, {} asked for now, {} waiting.",
                count(n("videos"), "video"),
                count(n("pictures"), "picture"),
                n("ready"),
                n("asked"),
                n("waiting")
            );
            if n("failed") > 0 {
                t += &format!(" {} failed.", n("failed"));
            }
            if n("needPoppler") > 0 {
                t += &format!(
                    " {} left out: install poppler-utils for previews of PDF files.",
                    count(n("needPoppler"), "PDF")
                );
            }
            t
        }
        "preview" => match v["state"].as_str()? {
            "ready" if !v["sheet"].is_null() => format!(
                "The scrub sheet is written: {} pictures of {} x {}, {} beside each other, \
                 one for every {} seconds.",
                v["sheet"]["pictures"],
                v["width"],
                v["height"],
                v["sheet"]["columns"],
                v["sheet"]["stepMs"].as_u64()? as f64 / 1000.
            ),
            "ready" => format!(
                "The preview is written: {} x {}, {}.",
                v["width"],
                v["height"],
                bytes(&v["bytes"])
            ),
            "none" => format!("Nothing was written: {}.", cell(&v["reason"])),
            _ => "There is no preview yet; nothing was written. A device with previews makes it."
                .into(),
        },
        "play" => format!(
            "Open this address in a player on this computer:\n{}\nIt ends after {} minutes \
             without use, or with `drive play --stop`.",
            cell(&v["url"]),
            v["idleSeconds"].as_u64()?.div_ceil(60)
        ),
        _ => return None,
    })
}

/// What a worker says of itself, and how old that is.
fn worker(w: &Value) -> Option<String> {
    let words = w["words"].as_array()?;
    let mut t: String = words
        .iter()
        .filter_map(Value::as_str)
        .map(|l| clean(l) + "\n")
        .collect();
    if w["report"]["at"].is_u64() {
        t += &format!("Reported {}.\n", when(&w["report"]["at"]));
    }
    Some(t)
}

/// How much of the content a search looks through.
fn indexed(v: &Value) -> String {
    let (c, i) = (&v["coverage"]["content"], &v["index"]);
    let mut t = format!(
        "The content of {} of {} files that can be searched is indexed.\n",
        c["indexed"], c["covered"]
    );
    if c["cut"].as_u64().is_some_and(|n| n > 0) {
        t += &format!("Of {} of them only the beginning is.\n", c["cut"]);
    }
    if i["rebuilding"] == true {
        t += "The index is being built. Until it is ready, a search uses the former one.\n";
    } else if i["reading"] == true {
        t += "This device is still reading the index.\n";
    } else if c["indexed"] != c["covered"] {
        t += "`drive index --rebuild` indexes the rest.\n";
    }
    if let Some(n) = i["waiting"].as_u64().filter(|n| *n > 0) {
        t += &format!("{n} wait for a device that can read them.\n");
    }
    if i["failed"].as_u64().is_some_and(|n| n > 0) {
        t += &format!("{} could not be indexed lately.\n", i["failed"]);
    }
    if let Some(e) = i["error"].as_str() {
        t += &format!("The index could not be read: {}\n", clean(e));
    }
    t
}

fn jobs(n: u64) -> String {
    match n {
        0 => "No job was".into(),
        n => are(n, "job"),
    }
}

fn jobs_go(n: u64) -> String {
    match n {
        0 => "No job waited to go".into(),
        1 => "1 job goes".into(),
        n => format!("{n} jobs go"),
    }
}

/// What was left out of a folder, one line for each.
fn left_out(v: &Value) -> String {
    let list = v["skipped"].as_array().into_iter().flatten();
    list.map(|x| format!("\nLeft out {}: {}", cell(&x["path"]), cell(&x["reason"])))
        .collect()
}

/// The downloads of the server from the web.
fn fetches(v: &Value) -> String {
    let all = v["fetches"].as_array().map_or(&[][..], Vec::as_slice);
    if all.is_empty() {
        return match v["able"] == true {
            true => "The server downloads nothing now. `drive fetch start LINK /FOLDER` begins.",
            false => "This server does not download from the web.",
        }
        .into();
    }
    let mut out = String::new();
    for f in all {
        let n = |k: &str| size(f[k].as_u64().unwrap_or(0));
        let state = match f["state"].as_str().unwrap_or("") {
            "waiting" => "waits for its turn".to_string(),
            "fetching" => format!("{} of {}", n("bytes"), n("size")),
            "fetched" => "has arrived and is being saved".into(),
            "saving" => "is being saved by a device".into(),
            "lost" => "was interrupted and starts again".into(),
            _ => format!("FAILED: {}", cell(&f["reason"])),
        };
        let id: String = cell(&f["id"]).chars().take(8).collect();
        let name = f["name"].as_str().map_or("another download".into(), clean);
        let from = match f["stored"] == true {
            true => "unzipped from the vault".to_string(),
            false => format!("from {}", cell(&f["site"])),
        };
        out += &format!("{id}  {name}, {from}: {state}\n");
        if let Some(t) = f["trouble"].as_str() {
            out += &format!("          {}\n", clean(t));
        }
    }
    out.trim_end().into()
}

/// The synchronized folders, with what each of them needs from the person.
fn syncs(v: &Value) -> String {
    let all = v["syncs"].as_array().map_or(&[][..], Vec::as_slice);
    if all.is_empty() {
        return "No folder is synchronized. `drive sync add FOLDER /VAULT-FOLDER` begins one."
            .into();
    }
    let mut out = String::new();
    for s in all {
        let dir = cell(&s["dir"]);
        out += &match s["folder"].as_str() {
            Some(f) => format!("{dir} and {} in the vault\n", clean(f)),
            None => format!("{dir}\n"),
        };
        out += &match s["state"].as_str().unwrap_or("") {
            "synced" => format!("  The same on both sides, with {} files.", s["files"]),
            "asks" => "  It waits for an answer.".into(),
            "paused" => format!("  Paused. `drive sync resume {dir}` goes on."),
            "locked" => "  It goes on after the unlock.".into(),
            "away" => format!("  It waits: {}.", cell(&s["reason"])),
            "stopped" => format!("  STOPPED: {}.", cell(&s["reason"])),
            _ => match s["sending"].as_u64().unwrap_or(0) {
                0 => "  It is being compared.".to_string(),
                n => format!("  It is being compared; uploads on their way: {n}."),
            },
        };
        out.push('\n');
        let q = &s["question"];
        if q.is_object() {
            let (there, here) = (&q["in_vault"], &q["here"]);
            if there != 0 {
                out += &format!(
                    "  Files that are deleted here and would go to the trash of the vault: {there}\n"
                );
            }
            if here != 0 {
                out += &format!(
                    "  Files that are deleted in the vault and would go to the trash here: {here}\n"
                );
            }
            for n in q["names"].as_array().into_iter().flatten().take(10) {
                out += &format!("    {}\n", cell(n));
            }
            out += &format!(
                "  `drive sync approve {dir}` deletes them, `drive sync keep {dir}` brings them back.\n"
            );
        }
        for n in s["notes"].as_array().into_iter().flatten() {
            out += &format!("  {}: {}\n", cell(&n["path"]), cell(&n["why"]));
        }
        if let Some(n) = s["moreNotes"].as_u64().filter(|n| *n > 0) {
            out += &format!("  and {n} more\n");
        }
    }
    out
}

/// What programs saved into the mount and the vault does not have yet.
fn staged(v: &Value, then: &str) -> String {
    match v["staged"].as_u64().unwrap_or(0) {
        0 => String::new(),
        n => format!("\nFiles saved in the mounted folder that {then}, and wait encrypted on this computer: {n}."),
    }
}

fn uploaded(v: &Value) -> String {
    let one = v["job"].as_i64();
    let n = one.map_or(v["jobs"].as_array().map_or(0, Vec::len) as u64, |_| 1);
    let same = v["unchanged"].as_u64().unwrap_or(0);
    let mut t = match (one, n) {
        (Some(job), _) => format!("The upload is queued as job {job}."),
        (_, 0) if same > 0 => "Nothing to upload.".into(),
        (_, 0) => "No file was queued.".into(),
        (_, n) => format!(
            "{} queued, {} in all. `drive jobs` shows them.",
            are(n, "file"),
            bytes(&v["bytes"])
        ),
    };
    if same > 0 {
        t += &format!(" {} in the vault already, unchanged.", are(same, "file"));
    }
    t + &left_out(v)
}

fn downloaded(v: &Value) -> String {
    if let Some(job) = v["job"].as_i64() {
        return format!("The download is queued as job {job}.");
    }
    let n = v["jobs"].as_array().map_or(0, Vec::len) as u64;
    let mut t = format!(
        "{} ({}) come to {}. `drive jobs` shows them.",
        count(n, "file"),
        bytes(&v["bytes"]),
        cell(&v["folder"])
    );
    if v["renamed"].as_u64().is_some_and(|n| n > 0) {
        t += &format!(
            "\n{} got another name, because this file system cannot hold the own one; the name \
             map in the folder lists them.",
            v["renamed"]
        );
    }
    t + &left_out(v)
}

/// An error for a terminal: without the codes and addresses that only a
/// program needs. Its JSON form keeps them.
pub fn refusal(why: &str) -> String {
    const GONE: &str = "the service is unreachable: ";
    if let Some(i) = why.find(GONE) {
        return format!("{}the service is not reachable", &why[..i]);
    }
    if why.contains("the service refused: grantDenied") {
        return "the service refuses this device. Another device may have removed it, or it may not do \
                this; `drive status` says more"
            .into();
    }
    for lead in ["the service refused: ", "the service: "] {
        let Some((before, rest)) = why.split_once(lead) else {
            continue;
        };
        if let Some((code, title)) = rest.split_once(": ") {
            if !code.is_empty() && code.chars().all(|c| c.is_ascii_alphanumeric()) {
                return format!("{before}{lead}{title}");
            }
        }
    }
    why.into()
}

/// `: why` of a job, or nothing.
pub fn reason(j: &Value) -> String {
    match j["reason"].as_str() {
        Some(r) if !r.is_empty() => format!(": {}", clean(&refusal(r))),
        _ => String::new(),
    }
}

fn limits(l: &Value) -> String {
    let limit = |k: &str| match l[k].as_u64() {
        Some(n) => format!("{} per second", size(n)),
        None => "no limit".into(),
    };
    format!(
        "Sending: {}. Receiving: {}.",
        limit("upload"),
        limit("download")
    )
}

/// The state of a shared folder in a few words.
fn share_state(f: &Value) -> String {
    match f["state"].as_str() {
        Some("joining") => format!("waits for the owner, code {}", cell(&f["fingerprint"])),
        Some("askAgain") => match f["problem"].as_str() {
            Some(p) => clean(p),
            None => "not joined; ask again with `drive share join`".into(),
        },
        Some("removed") => "you have no access any more".into(),
        Some("broken") => format!("does not open: {}", cell(&f["problem"])),
        _ if f["securityWarning"].is_string() => {
            format!("WARNING: {}", cell(&f["securityWarning"]))
        }
        _ if f["locked"] == true => match f["problem"].as_str() {
            Some(p) => format!("locked: {}", clean(p)),
            None => "locked".into(),
        },
        _ if f["online"] != true => "the service is not reachable".into(),
        _ if f["kitMissing"] == true => "ready; its recovery key is not in your vault yet".into(),
        _ => "ready".into(),
    }
}

/// The mount of a vault, and the synchronized folders that need the person.
fn local_files(v: &Value, what: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut say = |line: String| out.push(line);
    let m = &v["mount"];
    if let Some(dir) = m["dir"].as_str().map(clean) {
        say(match (&m["mounted"], m["problem"].as_str()) {
            (Value::Bool(true), _) => format!("{what} is in the folder {dir}."),
            (_, Some(why)) => format!("{what} is not in {dir}: {}.", clean(why)),
            _ if v["locked"] == true => {
                format!("{what} is in the folder {dir} after the unlock.")
            }
            _ => format!("{what} comes into the folder {dir} in a moment."),
        });
    }
    if let Some(n) = m["staged"].as_u64().filter(|n| *n > 0) {
        say(format!(
            "Files saved in the mounted folder that are not uploaded yet: {n}."
        ));
    }
    for s in v["syncs"].as_array().into_iter().flatten() {
        let dir = cell(&s["dir"]);
        match s["state"].as_str() {
            Some("stopped") => say(format!(
                "The folder {dir} is not synchronized: see `drive sync list`."
            )),
            Some("asks") => say(format!(
                "The folder {dir} waits for an answer: see `drive sync list`."
            )),
            _ => {}
        }
    }
    out
}

fn status(v: &Value) -> String {
    let mut out = String::new();
    let mut say = |line: String| {
        out += &line;
        out.push('\n');
    };
    if let Some(w) = v["securityWarning"].as_str() {
        say(format!("WARNING: {}", clean(w)));
    }
    if v["vault"].is_null() {
        if v["removed"] == true {
            say(
                "A device with full access removed this computer from its vault. Its keys, settings and \
                 jobs are gone; files that you downloaded are still there."
                    .into(),
            );
        }
        say("There is no vault on this computer. Create one or pair this device.".into());
        if let Some(code) = v["pairingCode"].as_str() {
            say(format!(
                "It asks to join a vault with the code {}.",
                clean(code)
            ));
        }
    } else {
        say(format!(
            "Vault {} at {}",
            cell(&v["vault"]),
            cell(&v["service"])
        ));
        say(match (&v["locked"], &v["online"]) {
            (Value::Bool(true), _) => "The device is locked.".into(),
            _ if v["denied"] == true => {
                "The service refuses this device: another device may have removed it. To use it again, \
                 `drive set-aside` this vault and pair the device anew."
                    .into()
            }
            (_, Value::Bool(true)) => {
                format!(
                    "The device is unlocked and online, at revision {}.",
                    v["head"]
                )
            }
            _ => "The device is unlocked; the service is not reachable.".into(),
        });
        if v["owner"] == true && v["recovery"].is_string() && v["recovery"] != "recovery-ready" {
            say(
                "The recovery kit was never tested. Prove that your copy works: \
                 `drive test-kit KIT`."
                    .into(),
            );
            if v["kitKept"] == true {
                say(
                    "If the file is lost, save it again with `drive export-kit --out FILE`.".into(),
                );
            }
        }
    }
    for f in v["shared"].as_array().into_iter().flatten() {
        say(format!(
            "Shared folder {}: {}.",
            cell(&f["name"]),
            share_state(f)
        ));
    }
    if v["drill"]["last"]["passed"] == false {
        say("WARNING: the last recovery drill failed: see `drive drill`.".into());
    }
    if v["screenLock"]["on"] == true && v["screenLock"]["state"] == "none" {
        say(
            "WARNING: the vault should lock with the screen, and nothing in this session tells \
             when that locks."
                .into(),
        );
    }
    if v["sessionRefused"] == true {
        say("The account session ended: sign in again.".into());
    }
    let jobs: Vec<String> = v["jobs"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, n)| n.as_u64() != Some(0))
        .map(|(s, n)| format!("{n} {}", clean(s)))
        .collect();
    say(if jobs.is_empty() {
        "There are no jobs.".into()
    } else {
        format!("Jobs: {}.", jobs.join(", "))
    });
    if v["jobs"]["blocked"].as_u64().is_some_and(|n| n > 0) {
        say("A blocked job waits for you: see `drive jobs`.".into());
    }
    for line in local_files(v, "The vault") {
        say(line);
    }
    for f in v["shared"].as_array().into_iter().flatten() {
        for line in local_files(f, &format!("The shared folder {}", cell(&f["name"]))) {
            say(line);
        }
    }
    say(limits(&v["limits"]));
    if let Some(n) = v["notice"].as_str() {
        say(format!("Note: {}.", clean(n)));
    }
    out
}

/// What the tests of the provider of a target found.
fn provider_note(t: &Value) -> String {
    let id = cell(&t["targetId"]);
    let r = &t["report"];
    if r.is_null() {
        return format!("{id}: its provider was not tested.\n");
    }
    let named = |result: &str| -> Vec<&str> {
        let all = r["flags"].as_array().into_iter().flatten();
        all.filter(|f| f["result"] == result)
            .filter_map(|f| f["name"].as_str())
            .collect()
    };
    let mut out = format!(
        "{id}: its provider was tested on {} and {}.",
        time(r["at"].as_u64().unwrap_or(0)),
        if r["fit"] == true {
            "has what the service needs"
        } else {
            "lacks something that the service needs"
        }
    );
    for (result, word) in [("no", "Not there"), ("untested", "Not tested")] {
        let names = named(result);
        if !names.is_empty() {
            out += &format!(" {word}: {}.", names.join(", "));
        }
    }
    out + "\n"
}

/// A file that did not verify, in a check of all.
pub fn unverified(f: &Value) -> String {
    format!("{} is NOT whole: {}", cell(&f["path"]), cell(&f["problem"]))
}

/// How the check of every unverified file ended.
pub fn verified(v: &Value) -> String {
    let n = |k: &str| v[k].as_u64().unwrap_or(0);
    let files = |n: u64| format!("{n} {}", if n == 1 { "file" } else { "files" });
    if n("all") == 0 {
        return "Every file is verified already.".into();
    }
    let mut said = match n("failed") {
        0 => format!("{} checked, all whole.", files(n("checked"))),
        bad => format!("{} checked, {bad} NOT whole.", files(n("checked"))),
    };
    if n("checked") == 0 {
        said = "No file was checked.".into();
    }
    match (n("left"), v["stopped"] == true) {
        (0, _) => {}
        (left, true) => said += &format!(" The check was stopped with {} left.", files(left)),
        (left, false) => {
            said += &format!(" {} could not be read and stay unverified.", files(left))
        }
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_and_times_for_people() {
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1400), "1.4 kB");
        assert_eq!(size(999_600), "1.0 MB");
        assert_eq!(size(23_400_000_000), "23 GB");
        assert_eq!(time(0), "1970-01-01 00:00 UTC");
        assert_eq!(time(951_782_400), "2000-02-29 00:00 UTC");
        assert_eq!(time(1_798_761_599), "2026-12-31 23:59 UTC");
    }

    #[test]
    fn the_space_and_the_backup() {
        let mut v = json!({"head": 9, "targets": [{"targetId": "main", "role": "primary", "lag": 0,
                "provisional": true, "lastError": null},
                {"targetId": "second", "role": "replica", "lag": 3, "provisional": false, "lastError": BAD}],
            "usage": {"usedBytes": 1400, "reservedBytes": 100, "quotaBytes": 9000},
            "databaseBackup": {"state": "off", "at": null, "testedAt": null, "testProblem": null}});
        let said = answer("coverage", &v);
        assert!(
            said.starts_with("1.4 kB of 9.0 kB used, 7.5 kB free, 100 B held"),
            "{said}"
        );
        assert!(
            said.contains("3 revisions") && said.contains(SAFE),
            "{said}"
        );
        assert!(said.contains("Database backup: off\n"), "{said}");
        v["databaseBackup"] = json!({"state": "good", "at": 951_782_400, "testedAt": 951_782_400, "testProblem": "no space"});
        let said = answer("coverage", &v);
        assert!(
            said.contains("good on 2000-02-29 00:00 UTC, last restore test 2000"),
            "{said}"
        );
        assert!(said.contains("The restore test failed: no space"), "{said}");
        // The answer of an older service has neither.
        let said = answer("coverage", &json!({"targets": []}));
        assert!(
            said.contains("does not say how much") && said.contains("not known"),
            "{said}"
        );
    }

    /// A name from another device that clears the screen and turns the text.
    const BAD: &str = "a\u{1b}[2Jb\u{202e}c\n.txt";
    const SAFE: &str = "a\\u{1b}[2Jb\\u{202e}c\\u{a}.txt";

    #[test]
    fn every_text_form() {
        let ls = json!({"entries": [
            {"name": BAD, "kind": "file", "size": 1400, "at": 951_782_400, "versions": 2},
            {"name": "Photos", "kind": "folder", "size": null, "at": 0, "versions": 0}]});
        assert_eq!(
            answer("ls", &ls),
            format!(
                "KIND    SIZE    CHANGED               VERSIONS  NAME\n\
                 file    1.4 kB  2000-02-29 00:00 UTC  2         {SAFE}\n\
                 folder  -       -                     -         Photos\n"
            )
        );
        assert_eq!(
            answer("ls", &json!({"entries": []})),
            "The folder is empty.\n"
        );
        let u = json!({"uploading": [{"name": BAD, "size": 1400, "from": "desk", "provisional": true}]});
        assert_eq!(
            answer("uploading", &u),
            format!("STATE          SIZE    FROM  NAME\nnot saved yet  1.4 kB  desk  {SAFE}\n")
        );
        let found = json!({"total": 9, "results": [
            {"path": format!("/{BAD}"), "kind": "file", "trashed": true}]});
        assert_eq!(
            answer("search", &found),
            format!("KIND  PATH\nfile  /{SAFE} (in the trash)\n1 of 9 are shown.\n")
        );
        let jobs = json!({"jobs": [
            {"job": 12, "state": "blocked", "confirmedBytes": 10, "size": 2000, "name": BAD,
             "reason": "name collision"},
            {"job": 3, "state": "locked", "confirmedBytes": 0, "size": 0, "name": null}]});
        assert_eq!(
            answer("jobs", &jobs),
            format!(
                "JOB  STATE    DONE            NAME\n\
                 12   blocked  10 B of 2.0 kB  {SAFE}: name collision\n\
                 3    locked   0 B of 0 B      (locked)\n\
                 A blocked job waits for you. When its reason is gone: `drive resume JOB`. \
                 To another folder: `drive redirect JOB --to FOLDER`. To give it up: \
                 `drive cancel JOB`.\n"
            )
        );
        let devices = json!({"devices": [{"device": "ab12", "state": "current",
            "lastSeen": 951_782_400, "capabilities": ["read", "contribute"], "label": BAD,
            "thisDevice": true}]});
        assert_eq!(
            answer("devices", &devices),
            format!(
                "DEVICE  STATE    LAST USE              MAY               NAME\n\
                 ab12    current  2000-02-29 00:00 UTC  read, contribute  {SAFE} (this device)\n"
            )
        );
        let pairings = json!({"pairings": [{"request": "cd", "platform": BAD,
            "expiresAt": 951_782_400, "capabilities": ["read"]}]});
        assert_eq!(
            answer("pairings", &pairings),
            format!(
                "REQUEST  UNTIL                 PLATFORM{}  ASKS FOR\n\
                 cd       2000-02-29 00:00 UTC  {SAFE}  read\n",
                " ".repeat(SAFE.len() - 8)
            )
        );
        let vaults = json!({"vaults": [{"id": "v1", "at": 0, "service": BAD, "vault": "ef"}]});
        assert!(answer("vaults", &vaults).contains(&format!("v1  -          {SAFE}  ef\n")));
        let access = json!({"paths": [{"name": "disk", "source": BAD,
            "lastCheck": {"passed": false, "at": 0, "problem": "gone\u{7}"}}]});
        assert_eq!(
            answer("access-list", &access),
            format!(
                "NAME  LAST CHECK  RESULT             SOURCE\n\
                 disk  -           failed: gone\\u{{7}}  {SAFE}\n"
            )
        );
        let versions = json!({"versions": [
            {"revision": 7, "at": 951_782_400, "size": 5, "device": BAD, "current": true},
            {"revision": 4, "at": 951_782_400, "size": null, "device": "b", "purged": true}]});
        let t = answer("versions", &versions);
        assert!(
            t.contains(&format!("5 B   {SAFE}  current\n")) && t.contains("purged\n"),
            "{t}"
        );
        let trash = json!({"items": [{"kind": "file", "at": 0, "daysLeft": 3, "from": "/",
            "name": BAD}]});
        assert!(answer("trash-list", &trash).ends_with(&format!("3          /{SAFE}\n")));
        let plan = json!({"preview": true, "objects": 2, "bytes": 3000, "expiring": [
            {"kind": "file", "bytes": 5, "at": 0, "path": BAD}]});
        let t = answer("gc-plan", &plan);
        assert!(
            t.contains(SAFE) && t.contains("3.0 kB of storage in 2 objects") && t.contains("--yes")
        );
        let plans = json!({"plans": [], "halted": BAD});
        assert_eq!(
            answer("gc-list", &plans),
            format!("There is no deletion plan.\nDeletion is halted: {SAFE}\n")
        );
    }

    #[test]
    fn the_status_in_sentences() {
        let v = json!({"vault": "ab", "service": "https://a.example", "locked": false,
            "online": true, "head": 12, "jobs": {"complete": 3, "paused": 0},
            "limits": {"upload": 2_000_000, "download": null}, "sessionRefused": false});
        assert_eq!(
            answer("status", &v),
            "Vault ab at https://a.example\n\
             The device is unlocked and online, at revision 12.\n\
             Jobs: 3 complete.\n\
             Sending: 2.0 MB per second. Receiving: no limit.\n"
        );
        assert!(answer("status", &json!({"vault": null})).starts_with("There is no vault"));
    }

    #[test]
    fn what_was_done_in_sentences() {
        let says = |op: &str, v: Value| answer(op, &v);
        assert_eq!(
            says(
                "upload",
                json!({"jobs": [4, 5], "bytes": 1400, "unchanged": 1,
                       "skipped": [{"path": BAD, "reason": "a link"}]})
            ),
            format!(
                "2 files are queued, 1.4 kB in all. `drive jobs` shows them. 1 file is in the \
                 vault already, unchanged.\nLeft out {SAFE}: a link\n"
            )
        );
        assert_eq!(
            says("upload", json!({"job": 7})),
            "The upload is queued as job 7.\n"
        );
        let asked = says(
            "pair",
            json!({"request": "ab12", "fingerprint": "AB CD", "expiresAt": 951_782_400}),
        );
        assert!(
            asked.contains("drive approve ab12 --code 'AB CD' --label NAME"),
            "{asked}"
        );
        assert_eq!(
            says("tree", json!({"revision": 3})),
            "Done, as revision 3 of the vault.\n"
        );
        let plan = says(
            "gc-plan",
            json!({"expiredFromTrash": 0, "plan": {"planId": "p1", "executeAfter": 951_782_400,
                   "report": {"delete": [{}, {}], "bytes": 3000}}}),
        );
        assert!(
            plan.starts_with("2 stored objects (3.0 kB) will be deleted after 2000-02-29"),
            "{plan}"
        );
        let away = says("ls", json!({"away": true, "revision": 9, "entries": []}));
        assert!(away.starts_with("The service is not reachable. This is revision 9"));
    }

    #[test]
    fn an_account_says_its_state_and_what_it_depends_on() {
        let mut v = json!({"hosted": false, "state": "none", "usedBytes": 0, "vaults": []});
        // A deployment of one owner asks for no invitation.
        assert!(!answer("account", &v).contains("invitation"));
        v["hosted"] = json!(true);
        assert!(answer("account", &v).contains("drive account accept"));
        v["state"] = json!("suspended");
        v["storageOffered"] = json!(true);
        let t = answer("account", &v);
        assert!(
            t.contains("suspended") && t.contains("Only the provider"),
            "{t}"
        );
        v["state"] = json!("closing");
        v["closing"] = json!({"after": 951782400, "since": 1, "by": "account"});
        v["storage"] = json!({"kind": "mirror", "whole": true, "bucket": "b", "prefix": "p",
            "endpoint": "https://s3.example.com", "lag": 2, "pendingBytes": 3000,
            "failingSince": 951782400, "problem": BAD});
        let t = answer("account", &v);
        assert!(t.contains("closes after 2000-02-29"), "{t}");
        assert!(
            t.contains("2 revisions and 3.0 kB are still to be copied"),
            "{t}"
        );
        assert!(t.contains("WARNING") && !t.contains(BAD), "{t}");
    }

    #[test]
    fn an_error_without_codes_and_addresses() {
        for (why, text) in [
            (
                "the service is unreachable: http://a.example/v1/x?from=3: Connection Failed",
                "the service is not reachable",
            ),
            (
                "the service refused: quotaExceeded: the vault is full",
                "the service refused: the vault is full",
            ),
            ("no job 7", "no job 7"),
            (
                "the service: no such record: gone",
                "the service: no such record: gone",
            ),
        ] {
            assert_eq!(refusal(why), text);
        }
        assert!(refusal("the service refused: grantDenied: no").contains("this device"));
    }

    #[test]
    fn the_status_says_what_waits_for_the_owner() {
        let mut v = json!({"vault": "ab", "service": "s", "locked": false, "online": true,
            "head": 1, "jobs": {"blocked": 1}, "limits": {}, "owner": true,
            "recovery": "recovery-pending"});
        let t = answer("status", &v);
        assert!(
            t.contains("never tested") && t.contains("see `drive jobs`"),
            "{t}"
        );
        v["recovery"] = json!("recovery-ready");
        v["denied"] = json!(true);
        let t = answer("status", &v);
        assert!(!t.contains("never tested") && !t.contains("online"), "{t}");
        assert!(t.contains("drive set-aside"), "{t}");
    }

    #[test]
    fn any_other_answer() {
        let v = json!({"ok": true, "folder": BAD, "jobs": [1, 2],
            "skipped": [{"path": "/a", "reason": "a link"}, {"path": "/b", "reason": "odd"}]});
        assert_eq!(
            answer("facts", &v),
            format!(
                "folder: {SAFE}\njobs: 1, 2\nskipped:\n  - path: /a\n    reason: a link\n  \
                 - path: /b\n    reason: odd\n"
            )
        );
    }

    #[test]
    fn a_comparison_names_what_differs_and_what_it_did_not_look_at() {
        let v = json!({"same": false, "full": false, "files": 2, "folders": 1, "bytes": 2048,
            "otherTimes": 1, "transfers": false, "differences": [
                {"path": "a.txt", "what": "size", "here": 1024, "vault": 2048},
                {"path": "Old/", "what": "onlyHere"}]});
        assert_eq!(
            answer("compare", &v),
            "other size:      a.txt (1.0 kB here, 2.0 kB in the vault)\n\
             only here:       Old/\n\
             2 differences. 2 files and 1 folder are the same by name and size (2.0 kB).\n\
             Other time: 1 file. The content was not compared; --full does that.\n"
        );
    }
}
