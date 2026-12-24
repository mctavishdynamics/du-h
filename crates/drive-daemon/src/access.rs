//! The independent access check of the deployment profile. The owner gives
//! the daemon a read path to a recovery root that does not go through the
//! service: a directory, or an S3 prefix with read-only credentials. The
//! daemon keeps it in the keystore and never sends it to the service. Every
//! 7 days, and on request, it verifies the root through that path; the
//! result feeds the independently recoverable flag, and a passed check is
//! reported to the service as a confirmation of that target's coverage.

use std::sync::Arc;

use drive_archive::kit::{Kit, KitFile};
use drive_archive::source::{LocalDir, Source};
use drive_client::access::{check_root, check_roots, RootCheck};
use drive_protocol as wire;
use drive_recover::s3::{Addressing, S3Options, S3Source, StaticKeys};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::daemon::Daemon;
use crate::keystore::{AccessCheck, AccessPath};

/// The check interval and its expiry, author defaults of the profiles.
pub const CHECK_INTERVAL_SECONDS: u64 = 7 * 86400;
pub const CHECK_EXPIRY_SECONDS: u64 = 14 * 86400;
/// A failed check runs again after an hour.
pub const RETRY_SECONDS: u64 = 3600;
/// The objects that one check authenticates.
pub const SAMPLE: usize = 8;

/// The name of the check that takes all read paths as one archive. No read
/// path can have it.
const TOGETHER: &str = "";

/// How long a check tries. It runs again later, and does not hold up the
/// client.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(15);

pub fn open_source(path: &AccessPath) -> Result<Box<dyn Source>, String> {
    open_source_for(path, PATIENCE)
}

/// The same, trying for as long when the storage does not answer.
pub fn open_source_for(
    path: &AccessPath,
    patience: std::time::Duration,
) -> Result<Box<dyn Source>, String> {
    if path.source.starts_with("s3://") {
        let opts = S3Options {
            endpoint: path.endpoint.clone(),
            region: path.region.clone(),
            profile: "default".into(),
            addressing: if path.virtual_hosted {
                Addressing::Virtual
            } else {
                Addressing::Path
            },
            patience,
            keys: match (&path.access_key, &path.secret_key) {
                (Some(a), Some(s)) => Some(StaticKeys {
                    access_key: a.clone(),
                    secret_key: s.clone(),
                }),
                _ => None,
            },
        };
        Ok(Box::new(
            S3Source::open(&path.source, &opts).map_err(|e| e.message)?,
        ))
    } else {
        Ok(Box::new(
            LocalDir::open(&path.source).map_err(|e| e.message)?,
        ))
    }
}

/// What the reading process is told, through its input alone.
#[derive(Serialize, Deserialize)]
struct Alone {
    paths: Vec<AccessPath>,
    kit: String,
    probe: Vec<u8>,
}

/// This program as a reader that is told everything through its input. It
/// ends with the thread that starts it.
pub(crate) fn reader_process(command: &str) -> std::process::Command {
    use std::process::Stdio;
    // The file of this program can have been replaced by an update.
    let me = drive_system::process::me().unwrap_or_else(|_| "drive".into());
    let mut child = drive_system::process::command_that_ends_with_us(&me);
    child.arg(command).env_clear();
    // Only for a root that takes its credentials from the usual files.
    for (k, v) in std::env::vars_os() {
        let name = k.to_string_lossy();
        // Windows finds its own libraries and the home folder by the rest.
        let needed = ["HOME", "PATH"].contains(&name.as_ref())
            || cfg!(windows)
                && ["SYSTEMROOT", "USERPROFILE", "TEMP", "TMP"]
                    .iter()
                    .any(|n| name.eq_ignore_ascii_case(n));
        if needed || name.starts_with("AWS_") {
            child.env(k, v);
        }
    }
    child
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    child
}

/// Runs the reader core in a process that has no keystore, no session and no
/// address of the service.
fn read_alone(paths: &[AccessPath], kit: &str, probe: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let request = Zeroizing::new(
        serde_json::to_vec(&Alone {
            paths: paths.to_vec(),
            kit: kit.into(),
            probe: probe.into(),
        })
        .expect("JSON of a request"),
    );
    let mut child = reader_process("read-root")
        .spawn()
        .map_err(|e| format!("the reader did not start: {e}"))?;
    let _ = drive_system::process::tie(&child);
    let sent = child.stdin.take().expect("a pipe").write_all(&request);
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return sent.map_err(|e| e.to_string());
    }
    let why = String::from_utf8_lossy(&out.stderr);
    Err(why.lines().last().unwrap_or("the reader ended").to_string())
}

/// The other side of [`read_alone`]: reads the request from the input.
pub fn read_root() -> Result<(), String> {
    drive_system::process::end_with_starter();
    use std::io::Read;
    let mut request = Zeroizing::new(Vec::new());
    std::io::stdin()
        .read_to_end(&mut request)
        .map_err(|e| e.to_string())?;
    let r: Alone = serde_json::from_slice(&request).map_err(|e| e.to_string())?;
    let kit = match Kit::parse(&r.kit).map_err(|e| e.message)? {
        KitFile::Open(k) => k,
        KitFile::Protected(_) => return Err("the kit is protected".into()),
    };
    let sources = r.paths.iter().map(open_source).collect::<Result<_, _>>()?;
    let path = drive_client::Session::probe_path();
    drive_client::recovery::round_trip(kit, sources, &path, &r.probe).map_err(|e| e.message)
}

/// The service's target that a root copies: named, or found by location.
fn match_target(path: &AccessPath, coverage: &wire::Coverage) -> Option<String> {
    if let Some(t) = &path.target_id {
        return Some(t.clone());
    }
    let norm = |s: &str| s.trim_end_matches('/').to_string();
    let mine = norm(&path.source);
    let mine_dir = drive_system::place::real(&path.source).ok();
    coverage
        .targets
        .iter()
        .find(|t| {
            norm(&t.location) == mine
                || (mine_dir.is_some() && drive_system::place::real(&t.location).ok() == mine_dir)
        })
        .map(|t| t.target_id.clone())
}

fn view(path: &AccessPath, check: Option<&AccessCheck>, now: u64) -> Value {
    json!({
        "source": path.source,
        "endpoint": path.endpoint,
        "target": path.target_id,
        "hasCredentials": path.access_key.is_some(),
        "lastCheck": check.map(|c| check_view(c, now)),
    })
}

fn check_view(c: &AccessCheck, now: u64) -> Value {
    json!({
        "at": c.at, "passed": c.passed, "rootHead": c.root_head, "covered": c.covered,
        "sampled": c.sampled, "missing": c.missing, "damaged": c.damaged,
        "problem": c.problem, "confirmedTarget": c.confirmed_target,
        "expired": now.saturating_sub(c.at) > CHECK_EXPIRY_SECONDS,
    })
}

fn failed(problem: String) -> RootCheck {
    RootCheck {
        problem: Some(problem),
        ..Default::default()
    }
}

/// A check in the form that the keystore keeps.
fn kept(check: RootCheck, now: u64, confirmed_target: Option<String>) -> AccessCheck {
    AccessCheck {
        at: now,
        passed: check.passed(),
        root_head: check.root_head,
        covered: check.covered,
        sampled: check.sampled,
        missing: check.missing.len(),
        damaged: check.damaged,
        problem: check.problem,
        confirmed_target,
    }
}

impl Daemon {
    pub fn access_add(&self, name: &str, path: AccessPath) -> Result<Value, String> {
        if name.is_empty() || name.len() > 64 {
            return Err("a read path needs a name of 1 to 64 characters".into());
        }
        // A path that does not open is refused before it is kept.
        open_source(&path)?;
        self.change_keys(|k, _| {
            k.contents.access_paths.insert(name.to_string(), path);
            k.contents.access_checks.remove(name);
            k.contents.access_checks.remove(TOGETHER);
            Ok(())
        })?;
        Ok(json!({ "added": name }))
    }

    pub fn access_remove(&self, name: &str) -> Result<Value, String> {
        let removed = self.change_keys(|k, _| {
            k.contents.access_checks.remove(name);
            k.contents.access_checks.remove(TOGETHER);
            Ok(k.contents.access_paths.remove(name).is_some())
        })?;
        if !removed {
            return Err(format!("no read path {name}"));
        }
        Ok(json!({ "removed": name }))
    }

    pub fn access_list(&self) -> Result<Value, String> {
        let now = drive_client::system_clock();
        self.read_keys(|k| {
            let together = k.contents.access_checks.get(TOGETHER);
            Ok(
                json!({ "together": together.map(|c| check_view(c, now)), "paths": k.contents.access_paths.iter().map(|(n, p)| {
                let mut v = view(p, k.contents.access_checks.get(n), now);
                v["name"] = json!(n);
                v
            }).collect::<Vec<_>>() }),
            )
        })
    }

    /// Checks one read path, or every one when `name` is None.
    pub fn access_check(&self, name: Option<&str>) -> Result<Value, String> {
        let paths: Vec<(String, AccessPath)> = self.read_keys(|k| {
            Ok(k.contents
                .access_paths
                .iter()
                .filter(|(n, _)| name.is_none_or(|w| w == n.as_str()))
                .map(|(n, p)| (n.clone(), p.clone()))
                .collect())
        })?;
        if paths.is_empty() {
            return Err(match name {
                Some(n) => format!("no read path {n}"),
                None => "no read path is configured; add one with drive access add".into(),
            });
        }
        let now = drive_client::system_clock();
        let mut results = Vec::new();
        for (n, path) in paths {
            let check = self.check_one(&path, now)?;
            let v = view(&path, Some(&check), now);
            self.change_keys(|k, _| {
                k.contents.access_checks.insert(n.clone(), check);
                Ok(())
            })?;
            let mut v = v;
            v["name"] = json!(n);
            results.push(v);
        }
        let together = self.check_together(now)?;
        Ok(json!({ "checks": results, "together": together }))
    }

    /// Where a storage holds a part of the objects, no read path alone shows
    /// that everything is there. All of them together can.
    fn check_together(&self, now: u64) -> Result<Option<Value>, String> {
        let (paths, partial) = self.read_keys(|k| {
            let c = &k.contents;
            let partial = c
                .access_paths
                .keys()
                .any(|n| c.access_checks.get(n).is_some_and(|c| c.missing > 0));
            Ok((
                c.access_paths.values().cloned().collect::<Vec<_>>(),
                partial,
            ))
        })?;
        if paths.len() < 2 || !partial {
            self.change_keys(|k, _| {
                k.contents.access_checks.remove(TOGETHER);
                Ok(())
            })?;
            return Ok(None);
        }
        let sources: Result<Vec<_>, String> = paths.iter().map(open_source).collect();
        let check = self.reading(|s, _| {
            Ok(match sources {
                Ok(all) => check_roots(s, all, SAMPLE, now),
                Err(e) => failed(e),
            })
        })?;
        let check = kept(check, now, None);
        let v = check_view(&check, now);
        self.change_keys(|k, _| {
            k.contents.access_checks.insert(TOGETHER.into(), check);
            Ok(())
        })?;
        Ok(Some(v))
    }

    /// Lets another process read each root that has a read path here, with
    /// nothing but the kit. False when there is none. An error names the root
    /// that does not restore the probe.
    pub(crate) fn read_roots(&self, kit: &str, probe: &[u8]) -> Result<bool, String> {
        let paths = self.read_keys(|k| Ok(k.contents.access_paths.clone()))?;
        let spread = self
            .coverage()
            .is_ok_and(|c| c["placement"]["spread"] == true);
        if spread && !paths.is_empty() {
            // The test file is at some of the storages, and there may be no
            // read path to those. Then nothing was read independently.
            let all: Vec<AccessPath> = paths.into_values().collect();
            for attempt in 0..5 {
                if attempt > 0 {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
                if read_alone(&all, kit, probe).is_ok() {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        for (name, path) in &paths {
            let mut attempt = 0;
            while let Err(why) = read_alone(std::slice::from_ref(path), kit, probe) {
                // A copy gets the newest records a moment later.
                attempt += 1;
                if attempt == 5 {
                    return Err(format!(
                        "the kit opens this vault through the service, but not the storage at {name}: {why}"
                    ));
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
        Ok(!paths.is_empty())
    }

    fn check_one(&self, path: &AccessPath, now: u64) -> Result<AccessCheck, String> {
        let source = open_source(path);
        let (check, confirmed_target) = self.reading(|s, remote| {
            let check = match source {
                Ok(src) => check_root(s, src, SAMPLE, now),
                Err(e) => failed(e),
            };
            let mut confirmed = None;
            if check.passed() {
                let vault = s.state.vault();
                if let (Ok(cov), Some(digest)) = (remote.coverage(vault), check.covered_digest) {
                    if let Some(target) = match_target(path, &cov) {
                        let sent = remote.confirm_coverage(
                            vault,
                            &wire::ConfirmCoverage {
                                target_id: target.clone(),
                                number: check.covered,
                                digest: digest.hex(),
                                sampled: check.sampled,
                            },
                        );
                        if sent.is_ok() {
                            confirmed = Some(target);
                        }
                    }
                }
            }
            Ok((check, confirmed))
        })?;
        Ok(kept(check, now, confirmed_target))
    }

    /// Runs the checks that are due, beside the scheduler, which calls it
    /// when idle: a path that hangs holds up no transfer.
    pub(crate) fn access_due(self: &Arc<Self>) {
        let now = drive_client::system_clock();
        let due: Vec<String> = match self.read_keys(|k| {
            Ok(k.contents
                .access_paths
                .keys()
                .filter(|n| {
                    k.contents.access_checks.get(*n).is_none_or(|c| {
                        let wait = if c.passed {
                            CHECK_INTERVAL_SECONDS
                        } else {
                            RETRY_SECONDS
                        };
                        now.saturating_sub(c.at) >= wait
                    })
                })
                .cloned()
                .collect())
        }) {
            Ok(d) => d,
            Err(_) => return,
        };
        if !due.is_empty() {
            self.beside("access", move |me| {
                for n in due {
                    let _ = me.access_check(Some(&n));
                }
            });
        }
    }

    /// The independently recoverable evidence for the status: the highest
    /// revision that a passed, unexpired check covered.
    pub fn independent_status(&self) -> Value {
        let now = drive_client::system_clock();
        self.read_keys(|k| {
            let best = k
                .contents
                .access_checks
                .iter()
                .filter(|(_, c)| c.passed && now.saturating_sub(c.at) <= CHECK_EXPIRY_SECONDS)
                .max_by_key(|(_, c)| (c.covered, c.at));
            Ok(match best {
                Some((n, c)) => json!({
                    "covered": c.covered, "checkedAt": c.at,
                    "path": if n == TOGETHER { "all read paths together" } else { n.as_str() },
                }),
                None => json!({
                    "covered": null,
                    "reason": if k.contents.access_paths.is_empty() {
                        "no independent read path; recovery depends on the service"
                    } else {
                        "no passed check in the last 14 days"
                    },
                }),
            })
        })
        .unwrap_or(json!({ "covered": null, "reason": "the device is locked" }))
    }
}
