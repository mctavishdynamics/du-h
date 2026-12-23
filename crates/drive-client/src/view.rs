//! What a client shows of an open vault, and the changes that a person
//! makes to its tree, as one JSON operation each. The browser client and
//! the desktop daemon answer their interfaces with the same code, so both
//! show the same and refuse the same.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use drive_archive::catalog::{Node, NodeKind, VersionEntry};
use drive_archive::crypto::Identity;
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
                    // With one owner device, its loss ends the administration
                    // of the vault: the apps say so until there is another.
                    "ownerDevices": s.owner_devices().len(),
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
                    "trashed": t.revision,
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
                let n = commit(s, &[], |s| {
                    destination(s, folder)?;
                    s.check_name(folder, name.as_bytes(), None, &[])?;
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
                let id = named(s, req)?.id;
                let name = text(req, "name")?.to_string();
                let n = commit(s, &[], |s| {
                    let parent = node(s, req)?.parent;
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
                    destination(s, folder)?;
                    let mut taken = HashSet::new();
                    let mut ops = Vec::new();
                    for id in &ids {
                        if s.catalog.is_ancestor_or_self(*id, folder) {
                            return Err(ArchiveError::invalid("a folder cannot move into itself"));
                        }
                        let name = present(s, *id)?.name.clone();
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
                    ids.iter()
                        .map(|id| {
                            present(s, *id)?;
                            Ok(Operation::new(OpKind::Trash, *id))
                        })
                        .collect()
                })?;
                json!({ "revision": n })
            }
            "untrashItem" => {
                let ids = nodes(s, req)?;
                let n = commit_all(s, &[], |s| {
                    let mut taken = HashSet::new();
                    let mut ops = Vec::new();
                    for id in &ids {
                        let n = present(s, *id)?;
                        let t = n
                            .trashed
                            .as_ref()
                            .ok_or_else(|| ArchiveError::invalid("the item is not in the trash"))?;
                        let home = t.original_parent;
                        // A folder that comes back in the same change is no
                        // longer gone.
                        let gone = s.catalog.nodes.get(&home).is_none_or(|p| p.purged)
                            || (s.catalog.in_trash(home) && !ids.contains(&home));
                        // Its folder may be gone: then it returns to the top.
                        let parent = if gone { s.state.root() } else { home };
                        s.check_name(parent, &n.name, Some(*id), &[])?;
                        alone(&mut taken, parent, &n.name)?;
                        let mut op = Operation::new(OpKind::RestoreFromTrash, *id);
                        if gone {
                            op.parent_id = Some(parent);
                        }
                        ops.push(op);
                    }
                    Ok(ops)
                })?;
                json!({ "revision": n })
            }
            // Deletes an item of the trash for good. What the owner confirmed
            // is the item as the trash showed it: `trashed` names the revision
            // that moved it there, else the one that this session shows.
            "purgeItem" => {
                let n = named(s, req)?;
                let id = n.id;
                let confirmed = match req["trashed"].as_u64() {
                    Some(r) => r,
                    None => n
                        .trashed
                        .as_ref()
                        .map(|t| t.revision)
                        .ok_or_else(restored)?,
                };
                let n = commit(s, &[], |s| {
                    match &present(s, id)?.trashed {
                        Some(t) if t.revision == confirmed => {}
                        _ => return Err(restored()),
                    }
                    Ok(Operation::new(OpKind::Purge, id))
                })?;
                json!({ "revision": n })
            }
            "restoreItemVersion" => {
                let (n, v) = version(s, req)?;
                let r = commit(s, &[], |s| {
                    present(s, n.id)?;
                    let mut op = Operation::new(OpKind::RestoreVersion, n.id);
                    op.version_id = Some(v.version_id);
                    op.manifest_digest = Some(v.manifest_digest);
                    Ok(op)
                })?;
                json!({ "revision": r })
            }
            "preflight" => {
                let folder = node(s, req)?.id;
                let have = siblings(s, folder);
                let mut batch: HashSet<String> = HashSet::new();
                let list = req["names"].as_array().cloned().unwrap_or_default();
                json!({ "names": list.iter().filter_map(|v| v.as_str()).map(|name| {
                if let Err(p) = names::check(name.as_bytes()) {
                    return json!({ "name": name, "state": "invalid", "reason": p.text() });
                }
                let key = names::collision_key(name);
                if !batch.insert(key.clone()) {
                    return json!({ "name": name, "state": "duplicate" });
                }
                match have.iter().find(|x| x.1 == name.as_bytes()).or_else(|| have.iter().find(|x| x.0 == key)) {
                    None => json!({ "name": name, "state": "ok" }),
                    Some((_, exact, id, kind)) => json!({
                        "name": name,
                        "state": if exact == name.as_bytes() { "identical" } else { "similar" },
                        "existing": { "id": id.hex(), "name": String::from_utf8_lossy(exact),
                                      "kind": if *kind == NodeKind::Folder { "folder" } else { "file" } },
                    }),
                }
            }).collect::<Vec<_>>() })
            }
            _ => return Ok(None),
        };
        Ok(Some(answer))
    }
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

/// The item that a changing request names. Unlike [`node`], a request that
/// names none is an error, and the top folder is never changed.
fn named<'a>(s: &'a Session, req: &Value) -> Result<&'a Node> {
    if opt_text(req, "id").is_none_or(str::is_empty) {
        return Err(ArchiveError::invalid("the request names no item"));
    }
    let n = node(s, req)?;
    if n.id == s.state.root() {
        return Err(ArchiveError::invalid(
            "the top folder of the vault cannot be changed",
        ));
    }
    Ok(n)
}

/// An item that a change names, looked up again after each reload.
fn present(s: &Session, id: Id) -> Result<&Node> {
    s.catalog
        .nodes
        .get(&id)
        .filter(|n| !n.purged)
        .ok_or_else(|| ArchiveError::missing("the item is no longer in the vault"))
}

fn restored() -> ArchiveError {
    ArchiveError::invalid(
        "the item is not in the trash as it was shown; it was restored, maybe on another device, and nothing was deleted",
    )
}

/// Refuses a folder that takes nothing new: one that is gone, or that is in
/// the trash, itself or with a folder above it. What lands there would not
/// be seen, and would be deleted with it.
pub fn destination(s: &Session, folder: Id) -> Result<()> {
    let why = match s.catalog.nodes.get(&folder) {
        Some(n) if !n.purged && n.kind == NodeKind::Folder => {
            if !s.catalog.in_trash(folder) {
                return Ok(());
            }
            "the folder is in the trash"
        }
        _ => "the folder is no longer in the vault",
    };
    Err(ArchiveError::missing(format!(
        "missing destination: {why}; choose another folder"
    )))
}

/// The items that a changing request names, by `ids` or by one `id`.
fn nodes(s: &Session, req: &Value) -> Result<Vec<Id>> {
    let Some(list) = req["ids"].as_array() else {
        return Ok(vec![named(s, req)?.id]);
    };
    let mut out = Vec::new();
    for id in list {
        let id = named(s, &json!({ "id": id.as_str().unwrap_or("-") }))?.id;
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
        "name collision: two of the items are named {name} there"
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
            let label = s.open_with_catalog(&g.grant.label, 4096).ok()?;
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
