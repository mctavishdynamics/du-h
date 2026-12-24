//! The provisional preview that this device makes while it still uploads a
//! file, and the ones of other devices (format section 18.4). It is a help
//! for the eye: no failure here stops or delays an upload.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use drive_archive::model::caps;
use drive_archive::Id;
use drive_client::media::recipe_for;
use drive_client::pending::{Pending, PICTURE_BYTES};
use serde_json::{json, Value};

use crate::daemon::Daemon;
use crate::journal::{Job, Meta};
use crate::media::{can_make, has_caps, media_enabled, private_file, stills, Work};

/// An upload that ends before this shows its real preview soon enough.
fn after() -> Duration {
    crate::hook!("DRIVE_TEST_EARLY_MS")
        .and_then(|v| v.parse().ok())
        .map_or(Duration::from_secs(3), Duration::from_millis)
}

/// The largest file that is copied for this when the file system cannot
/// share its blocks.
const COPY: u64 = 2 << 30;

/// One upload that runs, for the thread that makes its preview.
#[derive(Default)]
pub(crate) struct Early {
    ended: AtomicBool,
    sending: Mutex<()>,
}

impl Early {
    /// The segments are all sent, or one failed. After a failure nothing is
    /// on its way any more when this returns.
    pub(crate) fn end(&self, failed: bool) {
        self.ended.store(true, Ordering::SeqCst);
        if failed {
            drop(self.sending.lock());
        }
    }
}

impl Daemon {
    /// Makes the preview beside the transfer, when that takes a while.
    pub(crate) fn preview_early(self: &Arc<Self>, job: &Job, meta: &Arc<Meta>) -> Arc<Early> {
        let early = Arc::new(Early::default());
        let (me, job, meta, e) = (self.clone(), job.clone(), meta.clone(), early.clone());
        std::thread::spawn(move || {
            // One decoder at a time, whatever the number of uploads.
            static ONE: Mutex<()> = Mutex::new(());
            let stop = || e.ended.load(Ordering::SeqCst) || me.is_locked();
            let start = Instant::now();
            while start.elapsed() < after() {
                if stop() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _one = ONE.lock();
            if stop() {
                return;
            }
            if let Err(why) = me.early(&job, &meta, &e, &stop) {
                if !stop() {
                    eprintln!("the preview of upload {} before its end: {why}", job.id);
                }
            }
        });
        early
    }

    fn early(
        &self,
        job: &Job,
        meta: &Meta,
        early: &Early,
        stop: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let (Some(session), Some(version)) = (job.session_id, job.version_id) else {
            return Ok(());
        };
        if meta.is_sealed() {
            return Ok(());
        }
        let name = meta.name.as_bytes();
        let Some(r) = recipe_for(name, "") else {
            return Ok(());
        };
        if !media_enabled() || !can_make(r, name) {
            return Ok(());
        }
        let s = self.last()?;
        if !has_caps(&s, caps::DERIVE | caps::READ | caps::CONTRIBUTE) {
            return Ok(());
        }
        let folder = match &meta.folder {
            Some(id) => Id::parse_hex(id),
            None => s.resolve(&meta.dest),
        }
        .map_err(|e| e.message)?;
        let work = Work::new(&self.scratch())?;
        self.room_for(r, job.size, 0)?;
        let source = Path::new(&meta.source);
        if !share_or_copy(source, &work.0.join("in"), stop)? {
            return Ok(());
        }
        // The bytes are those of the file that is being uploaded.
        if Self::check_source(meta).is_err() {
            return Err("the source changed".into());
        }
        let made = stills(&work.0, &meta.name, r, &["thumbnail"], stop)?;
        let (_, c) = made.into_iter().next().ok_or("no picture was made")?;
        if c.payload.len() > PICTURE_BYTES {
            return Err("the picture is too large".into());
        }
        let p = Pending {
            operation: job.operation_id,
            version,
            folder,
            name: meta.name.clone(),
            size: job.size,
            device: s.state.device(),
            width: c.width,
            height: c.height,
            jpeg: c.payload,
        };
        let record = s.seal_pending(&p).map_err(|e| e.message)?;
        let remote = self.device_remote()?;
        let _sending = early.sending.lock();
        if stop() {
            return Ok(());
        }
        remote.put_pending(session, record).map_err(|e| e.message)?;
        crate::hooks::done("early");
        Ok(())
    }

    /// The preview of an upload that failed or waits for a decision. One that
    /// was canceled, or whose session ended, the service dropped by itself.
    pub(crate) fn drop_early(&self, job: i64) {
        let job = self.journal().job(job).ok().flatten();
        let Some(session) = job
            .filter(|j| j.direction != "download")
            .and_then(|j| j.session_id)
        else {
            return;
        };
        if let Ok(remote) = self.device_remote() {
            let _ = remote.discard_pending(session);
        }
    }

    /// What is being uploaded into a folder, from every device. A window
    /// names the folder by its id.
    pub(crate) fn uploading(&self, req: &Value) -> Result<Value, String> {
        self.read_keys(|_| Ok(()))?;
        let remote = self.device_remote()?;
        let s = self.last()?;
        let folder = match (req["id"].as_str(), req["path"].as_str()) {
            (Some(""), _) => s.state.root(),
            (Some(id), _) => Id::parse_hex(id).map_err(|e| e.message)?,
            (None, path) => s.resolve(path.unwrap_or("/")).map_err(|e| e.message)?,
        };
        let records = remote
            .pending_previews(s.state.vault())
            .map_err(|e| e.message)?;
        let labels = drive_client::view::labels(&s);
        let list: Vec<Value> = s
            .pending_in(&records, folder)
            .iter()
            .map(|p| {
                let mut v = p.json();
                v["from"] = json!(labels.get(&p.device));
                v["here"] = json!(p.device == s.state.device());
                v["contentType"] = json!("image/jpeg");
                v["data"] = json!(drive_protocol::b64::encode(&p.jpeg));
                v
            })
            .collect();
        Ok(json!({ "uploading": list }))
    }
}

/// Puts the source where a decoder may read it: as a clone that shares the
/// blocks where the file system can do that, else as a copy.
fn share_or_copy(from: &Path, to: &Path, stop: &dyn Fn() -> bool) -> Result<bool, String> {
    use std::io::{Read, Write};
    let mut from = fs::File::open(from).map_err(|e| e.to_string())?;
    let mut out = private_file(to)?;
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: both are open files of this process.
        if unsafe { libc::ioctl(out.as_raw_fd(), libc::FICLONE, from.as_raw_fd()) } == 0 {
            return Ok(true);
        }
    }
    if from.metadata().map_err(|e| e.to_string())?.len() > COPY {
        return Ok(false);
    }
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if stop() {
            return Ok(false);
        }
        match from.read(&mut buf).map_err(|e| e.to_string())? {
            0 => return Ok(true),
            n => out.write_all(&buf[..n]).map_err(|e| e.to_string())?,
        }
    }
}
