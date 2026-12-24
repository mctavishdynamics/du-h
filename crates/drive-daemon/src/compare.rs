//! The comparison of a local folder with a vault folder after moving in: it
//! names everything that is not the same on both sides, and changes nothing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use drive_archive::catalog::NodeKind;
use drive_archive::Id;
use drive_client::view::siblings;
use drive_client::Session;
use serde_json::{json, Value};

use crate::batch::{digest_of, folder_here, same_time, Gather, Walk};
use crate::daemon::{version_secret, Daemon};
use crate::held::LOCKED;
use crate::journal::{Fingerprint, RESUMABLE};

/// The local entries of one folder by their exact names.
type Level = BTreeMap<String, Here>;

enum Here {
    /// The place of the folder in the list of the walk.
    Folder(usize),
    File(PathBuf, Fingerprint),
}

/// How far a comparison is.
#[derive(Default)]
struct Found {
    differences: Vec<Value>,
    files: u64,
    folders: u64,
    bytes: u64,
    /// Files of the same size with another time, whose content was not read.
    other_times: u64,
}

impl Found {
    fn differs(&mut self, path: &str, what: &str, here: Option<u64>, vault: Option<u64>) {
        let one = json!({ "path": path, "what": what, "here": here, "vault": vault });
        self.differences.push(one);
    }
}

impl Daemon {
    /// Compares what a local folder holds with a vault folder: names, kinds
    /// and sizes, and with `full` the content of every file.
    pub fn compare(&self, source: &Path, dest: &str, full: bool) -> Result<Value, String> {
        let source = folder_here(source)?;
        let s = self.fresh().map_err(|e| e.message)?;
        let top = s.resolve(dest).map_err(|e| e.message)?;
        if s.catalog.nodes[&top].kind != NodeKind::Folder {
            return Err(format!("{dest} is a file, not a folder"));
        }
        let mut walk = Walk::default();
        walk.inside(&source, &Gather::default())?;
        let mut levels: Vec<Level> = Vec::new();
        levels.resize_with(walk.folders.len() + 1, Level::default);
        let at = |parent: &Option<usize>| parent.map_or(0, |i| i + 1);
        for (i, (parent, name, ..)) in walk.folders.iter().enumerate() {
            levels[at(parent)].insert(name.clone(), Here::Folder(i + 1));
        }
        for (parent, name, path, print) in walk.files {
            levels[at(&parent)].insert(name, Here::File(path, print));
        }
        let mut found = Found::default();
        // An entry that cannot come along is missing in the vault for good.
        for (path, why) in &walk.skipped {
            let path = path.strip_prefix(&source).unwrap_or(path);
            found.differences.push(
                json!({ "path": path.display().to_string(), "what": "leftOut", "reason": why }),
            );
        }
        let left_out: Vec<String> = found
            .differences
            .iter()
            .filter_map(|d| d["path"].as_str().map(str::to_string))
            .collect();
        let mut open = vec![(top, 0, String::new())];
        while let Some((folder, level, above)) = open.pop() {
            let mut here = std::mem::take(&mut levels[level]);
            let mut there = siblings(&s, folder);
            there.retain(|x| !s.catalog.nodes[&x.2].is_system());
            there.sort_by(|a, b| a.1.cmp(&b.1));
            for (_, name, id, kind) in there {
                if self.is_locked() {
                    return Err(LOCKED.into());
                }
                let name = String::from_utf8_lossy(&name).into_owned();
                let path = format!("{above}{name}");
                match (here.remove(&name), kind) {
                    (Some(Here::Folder(i)), NodeKind::Folder) => {
                        found.folders += 1;
                        open.push((id, i, format!("{path}/")));
                    }
                    (Some(Here::File(local, print)), NodeKind::File) => {
                        file(&mut found, &s, id, &path, &local, &print, full)?;
                    }
                    (Some(_), _) => found.differs(&path, "kind", None, None),
                    // It is named already, with the reason.
                    (None, _) if left_out.contains(&path) => {}
                    (None, NodeKind::Folder) => {
                        found.differs(&format!("{path}/"), "onlyInVault", None, None);
                    }
                    (None, NodeKind::File) => {
                        let size = secret(&s, id).ok().map(|x| x.size);
                        found.differs(&path, "onlyInVault", None, size);
                    }
                }
            }
            for (name, entry) in here {
                let path = format!("{above}{name}");
                match entry {
                    Here::Folder(_) => {
                        found.differs(&format!("{path}/"), "onlyHere", None, None);
                    }
                    Here::File(_, print) => {
                        found.differs(&path, "onlyHere", Some(print.size), None);
                    }
                }
            }
        }
        let path = |d: &Value| d["path"].as_str().unwrap_or("").to_string();
        found.differences.sort_by_key(path);
        let mut going = RESUMABLE.to_vec();
        going.extend(["queued", "paused", "blocked"]);
        Ok(json!({
            "same": found.differences.is_empty(), "full": full,
            "files": found.files, "folders": found.folders, "bytes": found.bytes,
            "otherTimes": found.other_times, "differences": found.differences,
            // Then a file that is missing may only be on its way.
            "transfers": self.in_states(&going),
        }))
    }
}

fn secret(s: &Session, id: Id) -> Result<drive_archive::model::ManifestSecret, String> {
    let v = s.catalog.nodes[&id].current_version();
    let v = v.ok_or("the file has no current version")?;
    Ok(version_secret(s, &v.manifest_digest, v.revision)?.0)
}

fn file(
    found: &mut Found,
    s: &Session,
    id: Id,
    path: &str,
    local: &Path,
    print: &Fingerprint,
    full: bool,
) -> Result<(), String> {
    let vault = match secret(s, id) {
        Ok(v) => v,
        Err(why) => {
            found
                .differences
                .push(json!({ "path": path, "what": "unreadable", "reason": why }));
            return Ok(());
        }
    };
    let sizes = (Some(print.size), Some(vault.size));
    if sizes.0 != sizes.1 {
        found.differs(path, "size", sizes.0, sizes.1);
        return Ok(());
    }
    if full {
        match digest_of(local) {
            Ok(d) if d == vault.file_digest => {}
            Ok(_) => {
                found.differs(path, "content", sizes.0, sizes.1);
                return Ok(());
            }
            Err(e) => {
                found
                    .differences
                    .push(json!({ "path": path, "what": "unreadable", "reason": e.to_string() }));
                return Ok(());
            }
        }
    } else if !same_time(vault.mtime_ns, print.mtime_ns) {
        found.other_times += 1;
    }
    found.files += 1;
    found.bytes += print.size;
    Ok(())
}
