//! The account at the service on this computer, and its data export: every
//! file of the recovery roots of the account and its records, written into a
//! folder that the person chose. The export goes on where an earlier one into
//! the same folder stopped, and the recovery reader restores from the folder
//! with the kit alone. It needs the account session and no device, because
//! somebody who lost every device needs exactly this.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use drive_archive::{layout, Digest, Id};
use drive_protocol::account::{ExportFile, SetStorage};
use drive_remote::{hosting, RemoteStore};
use serde_json::{json, Value};

use crate::daemon::{Daemon, Settings};
use crate::paths::write_private;

/// The records of the account, beside the published layout.
const RECORDS: &str = "account.json";
/// How often the list is read again for what was written meanwhile. A vault in
/// use never ends to change, and the next export brings the rest.
const ROUNDS: usize = 5;
/// The files that are named when the service lost them.
const NAMED: usize = 20;

/// The export that runs or ran last in this process.
#[derive(Default)]
pub(crate) struct Export(Option<Arc<Run>>);

struct Run {
    to: PathBuf,
    stop: AtomicBool,
    told: Mutex<Told>,
}

#[derive(Clone, Default)]
struct Told {
    ended: bool,
    vaults: usize,
    /// Files that are in the folder and are what the service named.
    files: u64,
    bytes: u64,
    /// Those of them that this export fetched.
    fetched: u64,
    lost: u64,
    lost_files: Vec<String>,
    problem: Option<String>,
}

impl Run {
    fn view(&self) -> Value {
        let t = self.told.lock().expect("told").clone();
        json!({
            "state": match (t.ended, &t.problem) {
                (false, _) => "running",
                (true, None) if t.lost > 0 => "incomplete",
                (true, None) => "complete",
                (true, Some(_)) => "stopped",
            },
            "to": self.to, "vaults": t.vaults, "files": t.files, "bytes": t.bytes,
            "fetched": t.fetched, "lost": t.lost, "lostFiles": t.lost_files,
            "problem": t.problem,
        })
    }

    fn goes_on(&self) -> Result<(), String> {
        match self.stop.load(Ordering::SeqCst) {
            true => Err("the export was stopped; start it again with the same folder".into()),
            false => Ok(()),
        }
    }
}

/// The folder of an export: a new one, an empty one, or one that an export
/// began. The files of a person are never mixed with it.
fn folder(to: &Path) -> Result<(), String> {
    if !to.is_absolute() {
        return Err("the folder of the export needs an absolute path".into());
    }
    let say = |e: std::io::Error| format!("{}: {e}", to.display());
    fs::create_dir_all(to).map_err(say)?;
    let root = layout::RECORDS_PREFIX.split('/').next().unwrap_or("");
    for entry in fs::read_dir(to).map_err(say)? {
        let name = entry.map_err(say)?.file_name();
        if name != RECORDS && name != root {
            return Err(format!(
                "{} holds other files; choose an empty folder, or the one of an earlier export",
                to.display()
            ));
        }
    }
    Ok(())
}

/// Whether the file is there with these bytes. Its size when it is.
fn is_there(at: &Path, f: &ExportFile, digest: &Digest) -> Option<u64> {
    let length = fs::symlink_metadata(at).ok().filter(|m| m.is_file())?.len();
    if f.length.is_some_and(|l| l != length) {
        return None;
    }
    let bytes = fs::read(at).ok()?;
    (Digest::of(&bytes) == *digest).then_some(length)
}

/// Makes the folders above a file, and refuses one that leads elsewhere.
fn folders(to: &Path, key: &str) -> Result<PathBuf, String> {
    let mut at = to.to_path_buf();
    let mut parts: Vec<&str> = key.split('/').collect();
    let name = parts.pop().unwrap_or("");
    for part in parts {
        at.push(part);
        match fs::symlink_metadata(&at) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Err(format!("{} is no folder", at.display())),
            Err(_) => fs::create_dir(&at).map_err(|e| format!("{}: {e}", at.display()))?,
        }
    }
    Ok(at.join(name))
}

impl Daemon {
    /// The account of this computer, or the one that the request names. It
    /// needs no vault and no key.
    fn hosted_remote(settings: &Settings) -> Result<RemoteStore, String> {
        Self::remote(settings, None)
    }

    fn account_shown(&self, a: drive_protocol::account::AccountInfo) -> Value {
        let own = self.vault_id();
        let shared = self.shares_status();
        hosting::shown(&a, |id| {
            if own.as_deref() == Some(id) {
                return Some("of this computer".into());
            }
            let all = shared.as_array()?;
            let one = all.iter().find(|f| f["vault"] == id)?;
            one["name"].as_str().map(str::to_string)
        })
    }

    /// The operations on the account itself; none for the others.
    pub(crate) fn hosting_op(
        self: &Arc<Self>,
        op: &str,
        req: &Value,
    ) -> Option<Result<Value, String>> {
        let text = |k: &str| {
            let v = req[k].as_str();
            v.ok_or_else(|| format!("the request needs {k}"))
        };
        let ask = |f: &dyn Fn(&RemoteStore) -> drive_client::Result<_>| {
            let remote = Self::hosted_remote(&self.account_at(req)?)?;
            Ok(self.account_shown(f(&remote).map_err(|e| e.message)?))
        };
        Some(match op {
            "account" => ask(&|r| r.account()),
            "account-accept" => text("code").and_then(|code| ask(&|r| r.accept_account(code))),
            "account-close" => {
                let list = req["vaults"].as_array().into_iter().flatten();
                let vaults: Vec<String> = list
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect();
                ask(&|r| r.close_account(vaults.clone()))
            }
            "account-reopen" => ask(&|r| r.reopen_account()),
            "account-storage" => match serde_json::from_value::<SetStorage>(req["storage"].clone())
            {
                Ok(to) => ask(&|r| r.set_account_storage(Some(&to))),
                // The text of the error could repeat what was sent.
                Err(_) => Err("the request names no whole storage".into()),
            },
            "account-storage-remove" => ask(&|r| r.set_account_storage(None)),
            "account-export" => text("to").and_then(|to| self.export_start(req, Path::new(to))),
            "account-export-status" => Ok(self.export_status()),
            "account-export-stop" => {
                if let Some(run) = &self.export.lock().expect("export").0 {
                    run.stop.store(true, Ordering::SeqCst);
                }
                Ok(self.export_status())
            }
            _ => return None,
        })
    }

    pub(crate) fn export_status(&self) -> Value {
        match &self.export.lock().expect("export").0 {
            Some(run) => run.view(),
            None => json!({ "state": "none" }),
        }
    }

    fn export_start(self: &Arc<Self>, req: &Value, to: &Path) -> Result<Value, String> {
        let settings = self.account_at(req)?;
        folder(to)?;
        let run = Arc::new(Run {
            to: to.into(),
            stop: AtomicBool::new(false),
            told: Mutex::default(),
        });
        {
            let mut now = self.export.lock().expect("export");
            if now
                .0
                .as_ref()
                .is_some_and(|r| !r.told.lock().expect("told").ended)
            {
                return Err("an export runs already".into());
            }
            now.0 = Some(run.clone());
        }
        // Whatever ends the thread ends the export too.
        struct Ended(Arc<Run>);
        impl Drop for Ended {
            fn drop(&mut self) {
                let mut t = self.0.told.lock().expect("told");
                if !t.ended {
                    t.ended = true;
                    t.problem = Some("the export ended early; start it again".into());
                }
            }
        }
        let ended = Ended(run);
        let me = self.clone();
        std::thread::spawn(move || {
            let run = &ended.0;
            let result = me.export(&settings, run);
            let mut t = run.told.lock().expect("told");
            t.ended = true;
            t.problem = result.err();
        });
        Ok(self.export_status())
    }

    fn export(&self, settings: &Settings, run: &Run) -> Result<(), String> {
        // A session of the account can end before a large export does, and the
        // sign-in writes the next one into the file.
        let remote = || Self::hosted_remote(settings);
        let account = remote()?.account().map_err(|e| e.message)?;
        run.told.lock().expect("told").vaults = account.vaults.len();
        for v in &account.vaults {
            let vault = Id::parse_hex(&v.vault_id).map_err(|e| e.message)?;
            let mut done = HashSet::new();
            for _ in 0..ROUNDS {
                // The signed history goes last: whoever reads a folder that is
                // not complete finds an older vault and not a broken one.
                let mut last = Vec::new();
                let before = done.len();
                let mut after: Option<String> = None;
                loop {
                    run.goes_on()?;
                    let remote = remote()?;
                    let page = remote
                        .export_page(vault, after.as_deref())
                        .map_err(|e| e.message)?;
                    for f in page.files {
                        if done.contains(&f.key) {
                            continue;
                        }
                        done.insert(f.key.clone());
                        if f.key.starts_with(layout::OBJECTS_PREFIX) {
                            self.export_one(&remote, vault, &f, run)?;
                        } else {
                            last.push(f);
                        }
                    }
                    after = page.next;
                    if after.is_none() {
                        break;
                    }
                }
                for part in last.chunks(200) {
                    let remote = remote()?;
                    for f in part {
                        self.export_one(&remote, vault, f, run)?;
                    }
                }
                if done.len() == before {
                    break;
                }
            }
        }
        let records = remote()?.account_records().map_err(|e| e.message)?;
        write_private(&run.to.join(RECORDS), &records)
    }

    fn export_one(
        &self,
        remote: &RemoteStore,
        vault: Id,
        f: &ExportFile,
        run: &Run,
    ) -> Result<(), String> {
        run.goes_on()?;
        let digest = Digest::parse_hex(&f.digest).map_err(|e| e.message)?;
        let at = folders(&run.to, &f.key)?;
        let (size, fetched) = match is_there(&at, f, &digest) {
            Some(size) => (size, 0),
            None => {
                let got = remote.export_file(vault, &f.key, &digest);
                let Some(bytes) = got.map_err(|e| e.message)? else {
                    let mut t = run.told.lock().expect("told");
                    t.lost += 1;
                    if t.lost_files.len() < NAMED {
                        t.lost_files.push(f.key.clone());
                    }
                    return Ok(());
                };
                write_private(&at, &bytes)?;
                (bytes.len() as u64, 1)
            }
        };
        let mut t = run.told.lock().expect("told");
        t.files += 1;
        t.bytes += size;
        t.fetched += fetched;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_export_keeps_to_a_folder_of_its_own() {
        let tmp = tempfile::tempdir().unwrap();
        let own = tmp.path().join("own");
        folder(&own).unwrap();
        // A second export goes into what the first one made.
        let at = folders(&own, "archive/objects/ab/cd").unwrap();
        fs::write(&at, b"x").unwrap();
        fs::write(own.join(RECORDS), b"{}").unwrap();
        folder(&own).unwrap();
        // Not among the files of a person, and through no link.
        fs::write(own.join("letter.txt"), b"mine").unwrap();
        assert!(folder(&own).unwrap_err().contains("other files"));
        assert!(folder(Path::new("relative")).is_err());
        #[cfg(unix)]
        {
            let elsewhere = tmp.path().join("elsewhere");
            fs::create_dir(&elsewhere).unwrap();
            std::os::unix::fs::symlink(&elsewhere, own.join("archive/records")).unwrap();
            assert!(folders(&own, "archive/records/a/b").is_err());
            assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        }
    }

    #[test]
    fn a_file_that_is_there_counts_only_with_its_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().join("a");
        fs::write(&at, b"right").unwrap();
        let f = ExportFile {
            key: "archive/a".into(),
            digest: String::new(),
            length: Some(5),
        };
        assert_eq!(is_there(&at, &f, &Digest::of(b"right")), Some(5));
        fs::write(&at, b"wrong").unwrap();
        assert_eq!(is_there(&at, &f, &Digest::of(b"right")), None);
    }
}
