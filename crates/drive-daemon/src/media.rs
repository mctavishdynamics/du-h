//! Derivatives on a device: decoding under isolation, previews after an
//! upload, the worker that takes processing jobs, and the preview that a
//! client shows only after checking its binding.
//!
//! Decoders run as a separate process inside bubblewrap: no network, no
//! home, no keys, no credentials, only a scratch folder that holds the
//! verified plaintext, with limits on pixels, memory, CPU time, file size
//! and wall time. The daemon builds every invocation itself from a fixed
//! recipe; a job carries no command, path or URL.

use std::fs;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use drive_archive::model::{caps, SidecarContent};
use drive_archive::{Digest, Id};
use drive_client::media::{recipe, recipe_for, role_pixels, Recipe};
use drive_client::Session;
use drive_protocol::job::JobDetails;
use drive_remote::media_job;
use serde_json::{json, Value};

use crate::daemon::Daemon;
use crate::journal::Meta;

const BWRAP: &str = "/usr/bin/bwrap";
const FFMPEG: &str = "/usr/bin/ffmpeg";
const FFPROBE: &str = "/usr/bin/ffprobe";
/// The largest image that a decoder may open.
const MAX_PIXELS: u64 = 200_000_000;
/// The largest input of a decoder.
const MAX_INPUT: u64 = 2 << 30;
const WALL_SECONDS: u64 = 60;

/// Media work is off when DRIVE_MEDIA=off, as on a client without
/// decoders; its uploads then create jobs.
pub fn media_enabled() -> bool {
    std::env::var("DRIVE_MEDIA")
        .map(|v| v != "off")
        .unwrap_or(true)
        && Path::new(BWRAP).exists()
        && Path::new(FFMPEG).exists()
}

/// The scratch folder of decoders. It is emptied at every start, so that
/// output of a crashed run does not survive it.
pub fn scratch_root(state: &Path) -> PathBuf {
    state.join("scratch")
}

pub fn clean_scratch(state: &Path) {
    let root = scratch_root(state);
    let _ = fs::remove_dir_all(&root);
    let _ = fs::create_dir_all(&root);
}

/// Runs a decoder inside the sandbox with `work` as its only writable
/// folder, mounted at /work.
fn sandboxed(work: &Path, program: &str, args: &[String]) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new(BWRAP);
    cmd.args([
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--symlink",
        "usr/bin",
        "/bin",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
        "--bind",
    ])
    .arg(work)
    .args(["/work", "--chdir", "/work", program])
    .args(args)
    .env_clear()
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    // SAFETY: setrlimit is async-signal-safe; the closure allocates nothing.
    unsafe {
        cmd.pre_exec(|| {
            let lim = |res, v: u64| {
                let r = libc::rlimit {
                    rlim_cur: v,
                    rlim_max: v,
                };
                libc::setrlimit(res, &r);
            };
            lim(libc::RLIMIT_AS, 4 << 30);
            lim(libc::RLIMIT_CPU, WALL_SECONDS);
            lim(libc::RLIMIT_FSIZE, 512 << 20);
            lim(libc::RLIMIT_NOFILE, 256);
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start the decoder: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(WALL_SECONDS);
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => {
                let mut out = Vec::new();
                if let Some(mut so) = child.stdout.take() {
                    let _ = so.read_to_end(&mut out);
                }
                if !status.success() {
                    return Err(format!("the decoder failed ({status})"));
                }
                return Ok(out);
            }
            None if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("the decoder ran out of time and was stopped".into());
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn probe(work: &Path, file: &str) -> Result<(u64, u64), String> {
    let out = sandboxed(
        work,
        FFPROBE,
        &[
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0",
            &format!("/work/{file}"),
        ]
        .map(String::from),
    )?;
    let text = String::from_utf8_lossy(&out);
    let line = text.lines().next().unwrap_or("").trim();
    let (w, h) = line
        .split_once(',')
        .and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)))
        .ok_or_else(|| "the decoder found no picture".to_string())?;
    Ok((w, h))
}

/// Makes the derivatives of a recipe from verified plaintext.
pub fn derive(
    plain: &[u8],
    r: Recipe,
    scratch: &Path,
) -> Result<Vec<(String, SidecarContent)>, String> {
    if plain.len() as u64 > MAX_INPUT {
        return Err("the file is larger than a decoder may read".into());
    }
    let work = scratch.join(Id::random().hex());
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let result = (|| {
        fs::write(work.join("in"), plain).map_err(|e| e.to_string())?;
        let (w, h) = probe(&work, "in")?;
        if w == 0 || h == 0 || w.saturating_mul(h) > MAX_PIXELS {
            return Err(format!(
                "a picture of {w} by {h} pixels is outside the decoder limits"
            ));
        }
        let mut out = Vec::new();
        for role in r.roles {
            let px = role_pixels(role);
            let name = format!("{role}.jpg");
            let mut args: Vec<String> = vec![
                "-loglevel".into(),
                "error".into(),
                "-nostdin".into(),
                "-y".into(),
            ];
            if r.id == "video-poster" {
                args.extend(["-ss".into(), "1".into()]);
            }
            args.extend([
                "-i".into(),
                "/work/in".into(),
                "-map_metadata".into(),
                "-1".into(),
                "-vf".into(),
                format!("scale='min(iw,{px})':'min(ih,{px})':force_original_aspect_ratio=decrease"),
                "-frames:v".into(),
                "1".into(),
                "-c:v".into(),
                "mjpeg".into(),
                "-q:v".into(),
                "4".into(),
                "-f".into(),
                "image2".into(),
                format!("/work/{name}"),
            ]);
            let made = sandboxed(&work, FFMPEG, &args)
                .and_then(|_| fs::read(work.join(&name)).map_err(|e| e.to_string()));
            // A video shorter than a second has its poster at the start.
            let bytes = match made {
                Ok(b) if !b.is_empty() => b,
                _ if r.id == "video-poster" => {
                    let start = args.iter().position(|a| a == "-ss").unwrap();
                    args.drain(start..start + 2);
                    sandboxed(&work, FFMPEG, &args)?;
                    fs::read(work.join(&name)).map_err(|e| e.to_string())?
                }
                Ok(_) => return Err("the decoder wrote nothing".into()),
                Err(e) => return Err(e),
            };
            let (dw, dh) = probe(&work, &name)?;
            out.push((
                role.to_string(),
                SidecarContent {
                    content_type: "image/jpeg".into(),
                    width: dw,
                    height: dh,
                    payload: bytes,
                },
            ));
        }
        Ok(out)
    })();
    let _ = fs::remove_dir_all(&work);
    result
}

fn has_caps(s: &Session, need: u64) -> bool {
    s.history.head().is_some_and(|h| {
        h.state.capabilities(
            s.state.device(),
            &s.keys.device.public(),
            h.number,
            (s.clock)(),
        ) & need
            == need
    })
}

impl Daemon {
    fn scratch(&self) -> PathBuf {
        scratch_root(&self.paths.state)
    }

    /// After an upload: the uploading client makes the derivatives when it
    /// can, from the local source checked against the version's digest;
    /// otherwise it creates a job so that the work survives it closing.
    pub(crate) fn derivatives_after_upload(
        &self,
        manifest: &Digest,
        meta: &Meta,
    ) -> Result<(), String> {
        let scratch = self.scratch();
        self.owner_session(|s, remote| {
            let Some((name, v)) = s.catalog.nodes.values().find_map(|n| {
                n.versions
                    .iter()
                    .find(|v| &v.manifest_digest == manifest)
                    .map(|v| (n.name.clone(), v.clone()))
            }) else {
                return Ok(());
            };
            let (file_digest, content_type, _) = s.version_facts(&v).map_err(|e| e.message)?;
            let Some(r) = recipe_for(&name, &content_type) else {
                return Ok(());
            };
            if media_enabled() && has_caps(s, caps::DERIVE) {
                let plain = fs::read(&meta.source)
                    .ok()
                    .filter(|b| Digest::of(b) == file_digest);
                if let Some(plain) = plain {
                    if let Ok(made) = derive(&plain, r, &scratch) {
                        let job_key = media_job(&v, r).key();
                        let records = made
                            .iter()
                            .map(|(role, c)| s.seal_sidecar(&v, r, role, job_key, c))
                            .collect();
                        remote
                            .publish_sidecars(s.state.vault(), records)
                            .map_err(|e| e.message)?;
                        return Ok(());
                    }
                }
            }
            remote
                .request_derivatives(s, &v, r)
                .map_err(|e| e.message)?;
            Ok(())
        })
    }

    /// A worker step: takes one offered job that this device may do, makes
    /// its derivatives and submits them. Returns true when it did a job.
    pub fn work_one(&self) -> Result<bool, String> {
        if !media_enabled() {
            return Ok(false);
        }
        let scratch = self.scratch();
        let delay = std::env::var("DRIVE_WORKER_DELAY_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0u64);
        self.owner_session(|s, remote| {
            if !has_caps(s, caps::READ | caps::DERIVE) {
                eprintln!("worker: this device holds no read and derive grant");
                return Ok(false);
            }
            let vault = s.state.vault();
            for offer in remote.job_offers(vault).map_err(|e| e.message)? {
                let skip = |why: &str| eprintln!("worker: job {} skipped: {why}", offer.job_id);
                // The creator signed the details and held contribute.
                let Some(head) = s.history.head() else { break };
                let Ok(creator) = Id::parse_hex(&offer.creator) else {
                    continue;
                };
                let Some(key) = head.state.device_key(creator) else {
                    skip("the creator holds no grant");
                    continue;
                };
                if head
                    .state
                    .capabilities(creator, &key, head.number, (s.clock)())
                    & caps::CONTRIBUTE
                    == 0
                    || JobDetails::verify(&offer.details, &offer.signature, &key).is_err()
                {
                    skip("the details are not signed by a contributing device");
                    continue;
                }
                let Ok(details) = JobDetails::decode(&offer.details) else {
                    continue;
                };
                if details.vault_id != vault {
                    continue;
                }
                let spec = match details.open(&s.keys.scope_access) {
                    Ok(spec) => spec,
                    Err(e) => {
                        skip(&format!("the details do not open: {}", e.message));
                        continue;
                    }
                };
                let Some(r) = recipe(&spec.recipe).filter(|r| r.version == spec.recipe_version)
                else {
                    skip("unknown recipe");
                    continue;
                };
                let Some((_, v)) = s.find_version(spec.source_version, spec.source_manifest) else {
                    skip("the source version is not in the catalog");
                    continue;
                };
                let Some(lease) = remote.claim_lease(&offer.job_id).map_err(|e| e.message)? else {
                    continue;
                };
                if delay > 0 {
                    std::thread::sleep(Duration::from_millis(delay));
                }
                let made = s
                    .read_version(&v)
                    .map_err(|e| e.message)
                    .and_then(|plain| derive(&plain, r, &scratch));
                match made {
                    Ok(made) => {
                        let records = made
                            .iter()
                            .map(|(role, c)| s.seal_sidecar(&v, r, role, spec.key(), c))
                            .collect();
                        // A stale lease loses: the result is discarded.
                        let _ = remote.submit_result(&offer.job_id, lease.epoch, records);
                    }
                    Err(e) => {
                        eprintln!("worker: job {} failed: {e}", offer.job_id);
                        let reason = drive_archive::crypto::seal(
                            e.as_bytes(),
                            &[&s.keys.scope_access.recipient()],
                        );
                        let _ = remote.fail_job(&offer.job_id, lease.epoch, &reason);
                    }
                }
                return Ok(true);
            }
            Ok(false)
        })
    }

    /// A derivative of the current version of a file, shown only after the
    /// client's own check; `pending` when none passes it. The picture is in
    /// the answer and never on disk.
    pub fn preview_data(&self, path: &str, role: &str) -> Result<Value, String> {
        let (id, vault, v) = {
            let session = self.session_ref().lock().expect("session");
            let s = session
                .as_ref()
                .ok_or("the service is not reachable; try again")?;
            let id = s.resolve(path).map_err(|e| e.message)?;
            let v = s.catalog.nodes[&id]
                .current_version()
                .cloned()
                .ok_or("the file has no current version")?;
            (id, s.state.vault(), v)
        };
        // The request runs without the session, so that pictures never
        // hold up browsing.
        let records = self
            .device_remote()?
            .sidecars(vault, v.version_id)
            .map_err(|e| e.message)?;
        let session = self.session_ref().lock().expect("session");
        let s = session.as_ref().ok_or("the device is locked")?;
        Ok(match s.best_sidecar(&records, &v, role) {
            Some((o, c)) => json!({
                "state": "ready", "id": id.hex(), "version": v.version_id.hex(), "role": role,
                "width": c.width, "height": c.height, "contentType": c.content_type,
                "signer": o.sidecar.signer_device.hex(),
                "data": drive_protocol::b64::encode(&c.payload),
            }),
            None => json!({ "state": "pending", "id": id.hex(), "role": role,
                            "offered": records.len() }),
        })
    }

    /// Writes a derivative to a file that the caller names.
    pub fn preview(&self, path: &str, role: &str, out: &Path) -> Result<Value, String> {
        let mut r = self.preview_data(path, role)?;
        if let Some(data) = r["data"].take().as_str() {
            let bytes = drive_protocol::b64::decode(data)?;
            r["bytes"] = json!(bytes.len());
            crate::paths::write_private(out, &bytes)?;
        }
        r.as_object_mut().expect("an answer").remove("data");
        Ok(r)
    }
}
