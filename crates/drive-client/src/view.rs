//! What a client shows of an open vault, and the changes that a person
//! makes to its tree, as one JSON operation each. The browser client and
//! the desktop daemon answer their interfaces with the same code, so both
//! show the same and refuse the same.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use drive_archive::catalog::{Node, NodeKind, VersionEntry};
use drive_archive::crypto::{self, Identity};
use drive_archive::model::{caps, ManifestSecret, OpKind, Operation, FLAG_SYSTEM};
use drive_archive::{names, ArchiveError, Digest, Id};
use serde_json::{json, Value};

use crate::media::recipe_for;
use crate::search::SearchIndex;
use crate::session::{Session, StagedVersion};
use crate::state::RecoveryStatus;
use crate::Result;

/// The trash period of the retention defaults.
pub const TRASH_DAYS: u64 = 30;

fn text<'a>(req: &'a Value, field: &str) -> Result<&'a str> {
    opt_text(req, field)
        .ok_or_else(|| ArchiveError::invalid(format!("the request needs a text field {field}")))
}

fn opt_text<'a>(req: &'a Value, field: &str) -> Option<&'a str> {
    req[field].as_str()
}

/// The start of the message of a change that finds its name taken. The
/// request can be repeated with a choice.
pub const NAME_COLLISION: &str = "name collision";
/// The start of the message of a restore from trash whose original folder
/// is gone. The request can be repeated with a folder.
pub const FOLDER_GONE: &str = "folder gone";

/// The code of an error message that a person answers with a choice:
/// `nameCollision` or `folderGone`.
pub fn error_code(message: &str) -> Option<&'static str> {
    [
        (NAME_COLLISION, "nameCollision"),
        (FOLDER_GONE, "folderGone"),
    ]
    .into_iter()
    .find(|(start, _)| {
        message
            .strip_prefix(start)
            .is_some_and(|m| m.starts_with(':'))
    })
    .map(|(_, code)| code)
}

pub fn status_text(status: RecoveryStatus) -> &'static str {
    match status {
        RecoveryStatus::Created => "created",
        RecoveryStatus::KitExported => "kit-exported",
        RecoveryStatus::RecoveryReady => "recovery-ready",
    }
}

/// What the views keep in memory: opened manifests and the search index.
/// A lock drops it.
#[derive(Default)]
pub struct Views {
    secrets: HashMap<Digest, (ManifestSecret, Identity)>,
    index: Option<SearchIndex>,
}

impl Views {
    /// The secret part of a version's manifest and its key, from memory
    /// after the first use.
    pub fn secret(&mut self, s: &Session, v: &VersionEntry) -> Result<&(ManifestSecret, Identity)> {
        if let Entry::Vacant(slot) = self.secrets.entry(v.manifest_digest) {
            let m = s
                .archive
                .manifest(&v.manifest_digest, &s.history, v.revision)?;
            let key = s.archive.version_key(m, &s.device_keyring())?;
            let secret = m.manifest.open_secret(&key)?;
            slot.insert((secret, key));
        }
        Ok(&self.secrets[&v.manifest_digest])
    }

    /// Answers one operation; `Ok(None)` when it is none of these.
    pub fn answer(&mut self, s: &mut Session, op: &str, req: &Value) -> Result<Option<Value>> {
        let answer = match op {
            "vault" => {
                let h = s.history.head().expect("open session");
                json!({
                    "vaultId": s.state.vault_id, "deviceId": s.state.device_id,
                    "label": s.state.device_label, "head": h.number,
                    "headDigest": h.digest.hex(), "verifiedAt": s.state.last_verified_at,
                    "owner": s.keys.owner.is_some() && has_caps(s, caps::MANAGE),
                    "contribute": has_caps(s, caps::CONTRIBUTE),
                    "derive": has_caps(s, caps::DERIVE),
                    "recoveryEpoch": s.state.recovery_epoch,
                    "recovery": status_text(s.state.status),
                    "root": s.state.root().hex(),
                    "name": vault_name(s).map(|n| n.name_text()),
                    "witnesses": h.state.witness_keys.len(),
                })
            }
            // -- the tree -------------------------------------------------------------
            "folder" => {
                let folder = node(s, req)?;
                if folder.kind != NodeKind::Folder {
                    return Err(ArchiveError::invalid("the item is not a folder"));
                }
                let mut crumbs = Vec::new();
                let mut at = folder;
                while at.id != s.state.root() {
                    crumbs.push(json!({ "id": at.id.hex(), "name": at.name_text() }));
                    match s.catalog.nodes.get(&at.parent) {
                        Some(p) => at = p,
                        None => break,
                    }
                }
                crumbs.reverse();
                let kids: Vec<&Node> = s
                    .catalog
                    .children(folder.id)
                    .into_iter()
                    .filter(|n| !n.purged && n.trashed.is_none() && !n.is_system())
                    .collect();
                let mut seen: HashMap<String, usize> = HashMap::new();
                for n in &kids {
                    *seen
                        .entry(names::collision_key(&n.name_text()))
                        .or_default() += 1;
                }
                json!({
                    "id": folder.id.hex(), "path": crumbs, "head": s.head().0,
                    "trashed": s.catalog.in_trash(folder.id),
                    "entries": kids.iter().map(|n| {
                        entry(n, seen[&names::collision_key(&n.name_text())] > 1)
                    }).collect::<Vec<_>>(),
                })
            }
            // Sizes and times are in the encrypted manifests: the page asks for
            // the rows that it shows.
            "facts" => {
                let ids = req["ids"].as_array().cloned().unwrap_or_default();
                let mut out = serde_json::Map::new();
                for id in ids.iter().filter_map(|v| v.as_str()) {
                    let Ok((_, v)) = version(s, &json!({ "id": id })) else {
                        continue;
                    };
                    out.insert(
                        id.into(),
                        match self.secret(s, &v) {
                            Ok((m, _)) => json!({
                                "size": m.size, "mtimeMs": m.mtime_ns / 1_000_000,
                                "contentType": m.content_type,
                            }),
                            Err(e) => json!({ "error": e.message }),
                        },
                    );
                }
                Value::Object(out)
            }
            "folders" => {
                let mut list: Vec<Value> = s
                .catalog
                .nodes
                .values()
                .filter(|n| {
                    n.kind == NodeKind::Folder
                        && !n.purged
                        && !n.is_system()
                        && !s.catalog.in_trash(n.id)
                })
                .map(|n| {
                    json!({ "id": n.id.hex(), "name": n.name_text(),
                            "parent": if n.id == s.state.root() { Value::Null } else { json!(n.parent.hex()) } })
                })
                .collect();
                list.sort_by_key(|v| v["name"].as_str().map(names::collision_key));
                json!({ "folders": list })
            }
            "versions" => {
                let n = node(s, req)?.clone();
                let times = times(s);
                let labels = labels(s);
                let mut out = Vec::new();
                for v in n.versions.iter().rev() {
                    let (at, device) = times.get(&v.revision).copied().unwrap_or((0, Id::ZERO));
                    let size = if v.purged {
                        None
                    } else {
                        self.secret(s, v).ok().map(|(m, _)| m.size)
                    };
                    out.push(json!({
                    "version": v.version_id.hex(), "revision": v.revision, "at": at,
                    "device": labels.get(&device).cloned().unwrap_or_else(|| device.hex()[..8].to_string()),
                    "size": size, "purged": v.purged,
                    "current": n.current_version().is_some_and(|c| c.version_id == v.version_id),
                }));
                }
                json!({ "id": n.id.hex(), "name": n.name_text(), "versions": out })
            }
            "trashList" => {
                let times = times(s);
                let now = (s.clock)();
                let mut out: Vec<Value> = Vec::new();
                for n in s.catalog.nodes.values().filter(|n| !n.purged) {
                    let Some(t) = &n.trashed else { continue };
                    let at = times.get(&t.revision).map_or(0, |x| x.0);
                    out.push(json!({
                    "id": n.id.hex(), "name": n.name_text(),
                    "kind": if n.kind == NodeKind::Folder { "folder" } else { "file" },
                    "from": s.catalog.display_path(t.original_parent), "at": at,
                    "daysLeft": (TRASH_DAYS * 86400).saturating_sub(now.saturating_sub(at)).div_ceil(86400),
                }));
                }
                out.sort_by_key(|v| std::cmp::Reverse(v["at"].as_u64()));
                json!({ "items": out })
            }
            "search" => {
                if self
                    .index
                    .as_ref()
                    .is_none_or(|i| i.coverage().revision != s.catalog.revision)
                {
                    self.index = Some(SearchIndex::build(&s.catalog));
                }
                let index = self.index.as_ref().expect("built");
                let c = index.coverage();
                let hits = index.query(text(req, "query")?, false, 200);
                json!({
                    "entries": hits.iter().filter_map(|h| s.catalog.nodes.get(&h.id).map(|n| {
                        let mut e = entry(n, false);
                        e["path"] = json!(h.path);
                        e["parent"] = json!(n.parent.hex());
                        e
                    })).collect::<Vec<_>>(),
                    "coverage": { "indexed": c.indexed, "total": c.total },
                })
            }
            // -- changes --------------------------------------------------------------
            "newFolder" => {
                let folder = node(s, req)?.id;
                let name = text(req, "name")?.to_string();
                // A client that shows the folder before it is saved names it.
                let id = match opt_text(req, "newId") {
                    Some(t) => Id::parse_hex(t)?,
                    None => Id::random(),
                };
                if s.catalog.nodes.contains_key(&id) {
                    return Err(ArchiveError::invalid("an item has this identifier already"));
                }
                // The names of the same source folder that preflight allowed
                // beside this one.
                let alike = alike(req, &name);
                let n = commit(s, &[], |s| {
                    live_folder(s, folder)?;
                    s.check_name(folder, name.as_bytes(), None, &alike)?;
                    let mut op = Operation::new(OpKind::CreateFolder, id);
                    op.parent_id = Some(folder);
                    op.name = Some(name.as_bytes().to_vec());
                    Ok(op)
                })?;
                json!({ "id": id.hex(), "revision": n })
            }
            "nameVault" => {
                if !has_caps(s, caps::MANAGE) {
                    return Err(ArchiveError::invalid(
                        "only an owner device names the vault",
                    ));
                }
                let name = text(req, "name")?.trim().to_string();
                names::check(name.as_bytes()).map_err(|p| ArchiveError::invalid(p.text()))?;
                let fresh = Id::random();
                let n = commit(s, &[], |s| {
                    let mut op = match vault_name(s) {
                        Some(n) => Operation::new(OpKind::Rename, n.id),
                        None => {
                            let mut op = Operation::new(OpKind::CreateFolder, fresh);
                            op.parent_id = Some(s.state.system());
                            op.flags = FLAG_SYSTEM;
                            op
                        }
                    };
                    op.name = Some(name.as_bytes().to_vec());
                    Ok(op)
                })?;
                json!({ "revision": n })
            }
            "renameItem" => {
                let id = node(s, req)?.id;
                let name = text(req, "name")?.to_string();
                let n = commit(s, &[], |s| {
                    let parent = below_root(s, id)?.parent;
                    s.check_name(parent, name.as_bytes(), Some(id), &[])?;
                    let mut op = Operation::new(OpKind::Rename, id);
                    op.name = Some(name.as_bytes().to_vec());
                    Ok(op)
                })?;
                json!({ "revision": n })
            }
            // One item or several: together they are one signed revision.
            "moveItem" => {
                let ids = nodes(s, req)?;
                let folder = node(s, &json!({ "id": text(req, "folder")? }))?.id;
                let n = commit_all(s, &[], |s| {
                    live_folder(s, folder)?;
                    let mut taken = HashSet::new();
                    let mut ops = Vec::new();
                    for id in &ids {
                        below_root(s, *id)?;
                        if s.catalog.is_ancestor_or_self(*id, folder) {
                            return Err(ArchiveError::invalid("a folder cannot move into itself"));
                        }
                        let name = s.catalog.nodes[id].name.clone();
                        s.check_name(folder, &name, Some(*id), &[])?;
                        alone(&mut taken, folder, &name)?;
                        let mut op = Operation::new(OpKind::Move, *id);
                        op.parent_id = Some(folder);
                        ops.push(op);
                    }
                    Ok(ops)
                })?;
                json!({ "revision": n })
            }
            "trashItem" => {
                let ids = nodes(s, req)?;
                let n = commit_all(s, &[], |s| {
                    let op = |id: &Id| {
                        below_root(s, *id)?;
                        Ok(Operation::new(OpKind::Trash, *id))
                    };
                    ids.iter().map(op).collect()
                })?;
                json!({ "revision": n })
            }
            // Back to the original folder, or all into `folder`. A gone
            // folder and a taken name are errors with their own codes, and
            // `keepBoth` answers the second.
            "untrashItem" => {
                let ids = nodes(s, req)?;
                let into = match opt_text(req, "folder") {
                    Some(t) => Some(node(s, &json!({ "id": t }))?.id),
                    None => None,
                };
                let keep_both = req["keepBoth"] == true;
                let n = commit_all(s, &[], |s| untrash(s, &ids, into, keep_both))?;
                json!({ "revision": n })
            }
            // The answer names the versions that are gone: the caller asks
            // the service to drop their derivatives.
            "purgeItem" => {
                let id = node(s, req)?.id;
                let gone = retained_below(s, id);
                let n = commit(s, &[], |s| {
                    below_root(s, id)?;
                    Ok(Operation::new(OpKind::Purge, id))
                })?;
                json!({ "revision": n, "purged": gone.iter().map(Id::hex).collect::<Vec<_>>() })
            }
            "restoreItemVersion" => {
                let (n, v) = version(s, req)?;
                let r = commit(s, &[], |_| {
                    let mut op = Operation::new(OpKind::RestoreVersion, n.id);
                    op.version_id = Some(v.version_id);
                    op.manifest_digest = Some(v.manifest_digest);
                    Ok(op)
                })?;
                json!({ "revision": r })
            }
            "preflight" => preflight(s, req)?,
            _ => return Ok(None),
        };
        Ok(Some(answer))
    }
}

/// Checks chosen names against a folder and against each other. The names
/// come from one source folder, unless `sources` gives the source folder of
/// each. Two names of one source folder that only fold alike may both come,
/// and each names the others in `alike`, which its upload or its new folder
/// passes on. The same name twice, or one like it from another source
/// folder, is a duplicate.
fn preflight(s: &Session, req: &Value) -> Result<Value> {
    let folder = node(s, req)?.id;
    let have = siblings(s, folder);
    let list = req["names"].as_array().cloned().unwrap_or_default();
    let mut batch: HashMap<String, Vec<(&str, &Value)>> = HashMap::new();
    let mut out = Vec::new();
    for (i, name) in list.iter().enumerate() {
        let Some(name) = name.as_str() else { continue };
        if let Err(p) = names::check(name.as_bytes()) {
            out.push(json!({ "name": name, "state": "invalid", "reason": p.text() }));
            continue;
        }
        let key = names::collision_key(name);
        let source = &req["sources"][i];
        let chosen = batch.entry(key.clone()).or_default();
        if chosen.iter().any(|(n, from)| *n == name || *from != source) {
            out.push(json!({ "name": name, "state": "duplicate" }));
            continue;
        }
        chosen.push((name, source));
        let same = have.iter().find(|x| x.1 == name.as_bytes());
        out.push(match same.or_else(|| have.iter().find(|x| x.0 == key)) {
            None => json!({ "name": name, "state": "ok" }),
            Some((_, exact, id, kind)) => json!({
                "name": name,
                "state": if exact == name.as_bytes() { "identical" } else { "similar" },
                "existing": { "id": id.hex(), "name": String::from_utf8_lossy(exact),
                              "kind": if *kind == NodeKind::Folder { "folder" } else { "file" },
                              "version": s.catalog.nodes[id].current_version().map(|v| v.version_id.hex()) },
            }),
        });
    }
    for n in &mut out {
        let name = n["name"].as_str().unwrap_or("").to_string();
        if !matches!(n["state"].as_str(), Some("invalid" | "duplicate")) {
            let alike: Vec<&str> = batch[&names::collision_key(&name)]
                .iter()
                .map(|x| x.0)
                .filter(|x| *x != name)
                .collect();
            if !alike.is_empty() {
                n["alike"] = json!(alike);
            }
        }
    }
    Ok(json!({ "names": out }))
}

/// The names in `alike` that fold as `name` does.
pub fn alike(req: &Value, name: &str) -> Vec<Vec<u8>> {
    let key = names::collision_key(name);
    let list = req["alike"].as_array().into_iter().flatten();
    list.filter_map(|v| v.as_str())
        .filter(|n| names::collision_key(n) == key)
        .map(|n| n.as_bytes().to_vec())
        .collect()
}

/// The operations that bring nodes back from the trash.
fn untrash(s: &Session, ids: &[Id], into: Option<Id>, keep_both: bool) -> Result<Vec<Operation>> {
    if let Some(f) = into {
        live_folder(s, f)?;
    }
    // The names that this change gives, by folder.
    let mut given: HashMap<Id, Vec<Vec<u8>>> = HashMap::new();
    let mut ops = Vec::new();
    for id in ids {
        let n = &s.catalog.nodes[id];
        let t = n
            .trashed
            .as_ref()
            .ok_or_else(|| ArchiveError::invalid("the item is not in the trash"))?;
        let parent = into.unwrap_or(t.original_parent);
        let shown = n.name_text();
        if into.is_none() && !comes_back(s, parent, ids) {
            return Err(ArchiveError::missing(format!(
                "{FOLDER_GONE}: the folder that held {shown} is gone; choose a folder to restore it into"
            )));
        }
        if s.catalog.is_ancestor_or_self(*id, parent) {
            return Err(ArchiveError::invalid("a folder cannot move into itself"));
        }
        let taken: Vec<Vec<u8>> = siblings(s, parent)
            .into_iter()
            .map(|x| x.1)
            .chain(given.get(&parent).into_iter().flatten().cloned())
            .collect();
        let fold = |n: &[u8]| names::collision_key(&String::from_utf8_lossy(n));
        let mut name = n.name.clone();
        if let Some(other) = taken.iter().find(|x| fold(x) == fold(&name)) {
            if !keep_both {
                return Err(ArchiveError::invalid(format!(
                    "{NAME_COLLISION}: {} is in that folder already; keep both or choose another folder",
                    String::from_utf8_lossy(other)
                )));
            }
            // Names that differ in bytes stay exact.
            if taken.contains(&name) {
                let keys = taken.iter().map(|x| fold(x)).collect();
                name = numbered(&shown, &keys).into_bytes();
                let mut op = Operation::new(OpKind::Rename, *id);
                op.name = Some(name.clone());
                ops.push(op);
            }
        }
        s.check_name(parent, &name, Some(*id), &taken)?;
        given.entry(parent).or_default().push(name);
        let mut op = Operation::new(OpKind::RestoreFromTrash, *id);
        op.parent_id = into;
        ops.push(op);
    }
    Ok(ops)
}

/// True when a folder is in the live tree once `ids` are back from trash.
fn comes_back(s: &Session, folder: Id, ids: &[Id]) -> bool {
    let mut at = folder;
    // A tree is never deeper than its count of nodes.
    for _ in 0..=s.catalog.nodes.len() {
        match s.catalog.nodes.get(&at) {
            Some(n) if n.purged || (n.trashed.is_some() && !ids.contains(&at)) => return false,
            Some(_) if at == s.state.root() => return true,
            Some(n) => at = n.parent,
            None => return false,
        }
    }
    false
}

/// Refuses a destination that is not a folder of the live tree.
pub fn live_folder(s: &Session, id: Id) -> Result<()> {
    match s.catalog.nodes.get(&id) {
        Some(n) if n.purged || n.is_system() || s.catalog.in_trash(id) => Err(
            ArchiveError::missing("the destination folder is no longer in the vault"),
        ),
        Some(n) if n.kind != NodeKind::Folder => {
            Err(ArchiveError::invalid("the destination is not a folder"))
        }
        Some(_) => Ok(()),
        None => Err(ArchiveError::missing(
            "the destination folder is no longer in the vault",
        )),
    }
}

/// The node of a change. The root cannot be renamed, moved, trashed or
/// purged, and a purged node is never named again.
pub fn below_root(s: &Session, id: Id) -> Result<&Node> {
    if id == s.state.root() {
        return Err(ArchiveError::invalid("the top of the vault cannot change"));
    }
    s.catalog
        .nodes
        .get(&id)
        .filter(|n| !n.purged)
        .ok_or_else(|| ArchiveError::missing("the item is no longer in the vault"))
}

/// The versions that a purge of the node removes, with those below it.
pub fn retained_below(s: &Session, id: Id) -> Vec<Id> {
    s.catalog
        .nodes
        .values()
        .filter(|n| s.catalog.is_ancestor_or_self(id, n.id))
        .flat_map(|n| n.versions.iter().filter(|v| !v.purged))
        .map(|v| v.version_id)
        .collect()
}

/// The revision times of the verified chain, for versions and trash.
pub fn times(s: &Session) -> HashMap<u64, (u64, Id)> {
    s.history
        .chain
        .iter()
        .map(|&i| &s.history.nodes[i])
        .filter_map(|n| {
            s.archive
                .revisions
                .get(&n.digest)
                .map(|r| (n.number, (r.revision.created_at, r.revision.signer_device)))
        })
        .collect()
}

/// The folder in the hidden system folder whose name is that of the vault.
fn vault_name(s: &Session) -> Option<&Node> {
    s.catalog
        .children(s.state.system())
        .into_iter()
        .filter(|n| n.kind == NodeKind::Folder && n.is_system() && !n.purged && n.trashed.is_none())
        .min_by_key(|n| (n.created_revision, n.id))
}

pub fn node<'a>(s: &'a Session, req: &Value) -> Result<&'a Node> {
    let id = match opt_text(req, "id") {
        Some(t) if !t.is_empty() => Id::parse_hex(t)?,
        _ => s.state.root(),
    };
    s.catalog
        .nodes
        .get(&id)
        .filter(|n| !n.purged && !n.is_system())
        .ok_or_else(|| ArchiveError::missing("the item is no longer in the vault"))
}

/// The items that a request names, by `ids` or by one `id`.
fn nodes(s: &Session, req: &Value) -> Result<Vec<Id>> {
    let Some(list) = req["ids"].as_array() else {
        return Ok(vec![node(s, req)?.id]);
    };
    let mut out = Vec::new();
    for id in list {
        let id = node(s, &json!({ "id": id.as_str().unwrap_or("-") }))?.id;
        if !out.contains(&id) {
            out.push(id);
        }
    }
    if out.is_empty() {
        return Err(ArchiveError::invalid("the request names no item"));
    }
    Ok(out)
}

/// Refuses two items of one change that would take the same name.
fn alone(taken: &mut HashSet<(Id, String)>, parent: Id, name: &[u8]) -> Result<()> {
    let name = String::from_utf8_lossy(name);
    if taken.insert((parent, names::collision_key(&name))) {
        return Ok(());
    }
    Err(ArchiveError::invalid(format!(
        "{NAME_COLLISION}: two of the items are named {name} there"
    )))
}

/// The version that a request names: by version id, else the current one.
pub fn version(s: &Session, req: &Value) -> Result<(Node, VersionEntry)> {
    let n = node(s, req)?;
    let v = match opt_text(req, "version") {
        Some(t) => {
            let id = Id::parse_hex(t)?;
            n.versions.iter().find(|v| v.version_id == id && !v.purged)
        }
        None => n.current_version(),
    }
    .ok_or_else(|| ArchiveError::missing("the version is no longer retained"))?;
    Ok((n.clone(), v.clone()))
}

pub fn has_caps(s: &Session, need: u64) -> bool {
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

/// The live siblings below a folder: collision key, exact name and node.
pub fn siblings(s: &Session, folder: Id) -> Vec<(String, Vec<u8>, Id, NodeKind)> {
    s.catalog
        .children(folder)
        .into_iter()
        .filter(|n| !n.purged && n.trashed.is_none())
        .map(|n| {
            (
                names::collision_key(&n.name_text()),
                n.name.clone(),
                n.id,
                n.kind,
            )
        })
        .collect()
}

pub fn entry(n: &Node, similar: bool) -> Value {
    let v = n.current_version();
    json!({
        "id": n.id.hex(),
        "name": n.name_text(),
        "kind": if n.kind == NodeKind::Folder { "folder" } else { "file" },
        "version": v.map(|v| v.version_id.hex()),
        "revision": v.map(|v| v.revision).unwrap_or(n.created_revision),
        "versions": n.versions.iter().filter(|v| !v.purged).count(),
        "similar": similar,
        "media": v.and_then(|_| recipe_for(&n.name, "")).map(|r| r.id),
    })
}

/// Commits one change, repeating it on the new head when another device
/// moved the head first.
pub fn commit(
    s: &mut Session,
    staged: &[StagedVersion],
    mut build: impl FnMut(&mut Session) -> Result<Operation>,
) -> Result<u64> {
    commit_all(s, staged, |s| Ok(vec![build(s)?]))
}

fn commit_all(
    s: &mut Session,
    staged: &[StagedVersion],
    mut build: impl FnMut(&mut Session) -> Result<Vec<Operation>>,
) -> Result<u64> {
    let mut attempt = 0;
    loop {
        let ops = build(s)?;
        match s.commit(ops, staged) {
            Ok(n) => return Ok(n),
            Err(e) if e.message.contains("staleHead") && attempt < 3 => {
                attempt += 1;
                s.reload()?;
            }
            Err(e) => {
                // The answer may be lost: the manifest decides.
                if let Some(m) = staged.first().map(|v| v.manifest_digest) {
                    if s.reload().is_ok() {
                        if let Some(v) = s
                            .catalog
                            .nodes
                            .values()
                            .flat_map(|n| &n.versions)
                            .find(|v| v.manifest_digest == m)
                        {
                            return Ok(v.revision);
                        }
                    }
                }
                return Err(e);
            }
        }
    }
}

/// The labels of every device that ever had a grant.
pub fn labels(s: &Session) -> HashMap<Id, String> {
    let Some(head) = s.history.head() else {
        return HashMap::new();
    };
    head.state
        .grants
        .values()
        .filter_map(|g| {
            let label = crypto::open(&g.grant.label, &s.keys.catalogs(), 4096).ok()?;
            Some((
                g.grant.device_id,
                String::from_utf8_lossy(&label).into_owned(),
            ))
        })
        .collect()
}

/// `name (2).ext`, with the first number whose name is free.
pub fn numbered(name: &str, taken: &HashSet<String>) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    (2..)
        .map(|n| format!("{stem} ({n}){ext}"))
        .find(|c| !taken.contains(&names::collision_key(c)))
        .expect("a free number")
}
