//! The answers of the daemon as text for a terminal. Names come from other
//! devices, and a reason can hold a name: everything goes out through
//! [`clean`], so that no name moves the cursor or turns text around.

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
            "BEHIND",
            "CHECKED BY A DEVICE",
            "PROBLEM",
        ],
        |t| {
            vec![
                cell(&t["targetId"]),
                cell(&t["role"]),
                match t["lag"].as_u64() {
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

/// The text of the answer to an operation.
pub fn answer(op: &str, v: &Value) -> String {
    match op {
        "status" => status(v),
        "coverage" => storage(v),
        "ls" => list(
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
        ),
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
                    vec![cell(&r["kind"]), cell(&r["path"]) + gone]
                },
            );
            let shown = v["results"].as_array().map_or(0, Vec::len) as u64;
            if v["total"].as_u64().is_some_and(|f| f > shown) {
                t += &format!("{shown} of {} are shown.\n", v["total"]);
            }
            t
        }
        "jobs" => list(
            &v["jobs"],
            "There are no jobs.",
            &["JOB", "STATE", "DONE", "NAME"],
            |j| {
                vec![
                    cell(&j["job"]),
                    cell(&j["state"]),
                    format!("{} of {}", bytes(&j["confirmedBytes"]), bytes(&j["size"])),
                    match &j["name"] {
                        Value::Null => "(locked)".into(),
                        n => cell(n),
                    } + &reason(j),
                ]
            },
        ),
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
                    cell(&d["capabilities"]),
                    cell(&d["label"]) + here,
                ]
            },
        ),
        "pairings" => list(
            &v["pairings"],
            "No device asks to join.",
            &["REQUEST", "UNTIL", "PLATFORM", "ASKS FOR"],
            |p| {
                vec![
                    cell(&p["request"]),
                    when(&p["expiresAt"]),
                    cell(&p["platform"]),
                    cell(&p["capabilities"]),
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
                        (Value::Bool(true), _) => "passed".into(),
                        (Value::Bool(false), Some(e)) => format!("failed: {}", clean(e)),
                        (Value::Bool(false), None) => "failed".into(),
                        _ => "not checked".into(),
                    };
                    vec![cell(&p["name"]), when(&c["at"]), result, cell(&p["source"])]
                },
            )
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
                    what.into(),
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
                 Nothing was changed. With --yes the listed items lose their history for good.\n",
                bytes(&v["bytes"]),
                cell(&v["objects"])
            );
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
            t
        }
        _ => {
            let mut out = String::new();
            plain(v, 0, &mut out);
            out
        }
    }
}

/// `: why` of a job, or nothing.
pub fn reason(j: &Value) -> String {
    match j["reason"].as_str() {
        Some(r) if !r.is_empty() => format!(": {}", clean(r)),
        _ => String::new(),
    }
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
            (_, Value::Bool(true)) => {
                format!(
                    "The device is unlocked and online, at revision {}.",
                    v["head"]
                )
            }
            _ => "The device is unlocked; the service is not reachable.".into(),
        });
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
    let limit = |k: &str| match v["limits"][k].as_u64() {
        Some(n) => format!("{} per second", size(n)),
        None => "no limit".into(),
    };
    say(format!(
        "Sending: {}. Receiving: {}.",
        limit("upload"),
        limit("download")
    ));
    if let Some(n) = v["notice"].as_str() {
        say(format!("Note: {}.", clean(n)));
    }
    out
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
                 3    locked   0 B of 0 B      (locked)\n"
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
    fn any_other_answer() {
        let v = json!({"ok": true, "folder": BAD, "jobs": [1, 2],
            "skipped": [{"path": "/a", "reason": "a link"}, {"path": "/b", "reason": "odd"}]});
        assert_eq!(
            answer("upload-tree", &v),
            format!(
                "folder: {SAFE}\njobs: 1, 2\nskipped:\n  - path: /a\n    reason: a link\n  \
                 - path: /b\n    reason: odd\n"
            )
        );
    }
}
