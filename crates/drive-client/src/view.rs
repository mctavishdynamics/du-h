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

use crate::content::ContentIndex;
use crate::media::recipe_for;
use crate::search::{Coverage, SearchIndex};
use crate::session::{Session, StagedVersion};
use crate::state::RecoveryStatus;
use crate::store::is_pending;
use crate::Result;

/// The trash period of the retention defaults.
pub const TRASH_DAYS: u64 = 30;

/// The most matches of a search that go to an interface at once.
const FOUND: usize = 1000;

/// The files that the list of recent ones holds.
const RECENT: usize = 200;

fn text<'a>(req: &'a Value, field: &str) -> Result<&'a str> {
    opt_text(req, field)
        .ok_or_else(|| ArchiveError::invalid(format!("the request needs a text field {field}")))
}

fn opt_text<'a>(req: &'a Value, field: &str) -> Option<&'a str> {
    req[field].as_str()
}

/// The start of the message of a restore from the trash whose original folder
/// is gone. The request can be repeated with a folder.
pub const FOLDER_GONE: &str = "folder gone";

pub fn status_text(status: RecoveryStatus) -> &'static str {
    match status {
        RecoveryStatus::Created => "created",
        RecoveryStatus::KitExported => "kit-exported",
        RecoveryStatus::RecoveryReady => "recovery-ready",
    }
}

/// The standing of the recovery kit as this device knows it. A device that
/// joined saw no kit, and the first one may have saved none: the kit works
/// only when some device restored the test file of the vault with it.
fn recovery(s: &Session) -> RecoveryStatus {
    let tested = || s.catalog.lookup(&Session::probe_path()).is_some();
    match s.state.status {
        RecoveryStatus::RecoveryReady if s.keys.owner.is_some() && !tested() => {
            RecoveryStatus::KitExported
        }
        known => known,
    }
}

/// How much of the vault a search looks through, for people and programs.
pub fn coverage(c: &Coverage) -> Value {
    json!({ "indexed": c.indexed, "total": c.total, "revision": c.revision,
            "complete": c.complete(),
            "content": { "covered": c.content, "indexed": c.content_indexed,
                         "cut": c.content_cut } })
}

/// What the views keep in memory: opened manifests and the search index.
/// A lock drops it.
#[derive(Default)]
pub struct Views {
    secrets: HashMap<Digest, (ManifestSecret, Identity)>,
    index: Option<SearchIndex>,
    /// The verified head that the index was built at.
    index_at: u64,
    /// The opened fragments of the content index.
    content: ContentIndex,
}

impl Views {
    /// The secret part of a version's manifest and its key, from memory
    /// after the first use.
    pub fn secret(&mut self, s: &Session, v: &VersionEntry) -> Result<&(ManifestSecret, Identity)> {
        if let Entry::Vacant(slot) = self.secrets.entry(v.manifest_digest) {
            let m = s.archive.version_manifest(v, &s.history)?;
            let key = s.archive.version_key(m, &s.device_keyring())?;
            let secret = m.manifest.open_secret(&key)?;
            slot.insert((secret, key));
        }
        Ok(&self.secrets[&v.manifest_digest])
    }

    /// Answers one operation; `Ok(None)` when it is none of these.
    pub fn answer(&mut self, s: &mut Session, op: &str, req: &Value) -> Result<Option<Value>> {
        match self.look(s, op, req)? {
            Some(v) => Ok(Some(v)),
            None => change(s, op, req),
        }
    }

    /// The search index at the verified head. The names are always of now;
    /// the content is what `set_content` gave last.
    pub fn search_index(&mut self, s: &Session) -> &SearchIndex {
        let head = s.head().0;
        if self.index.is_none() || self.index_at != head {
            let mut index = SearchIndex::build(&s.catalog);
            index.attach(s, &self.content);
            (self.index, self.index_at) = (Some(index), head);
        }
        self.index.as_ref().expect("built")
    }

    /// Exchanges the fragments of the content index at once: until then a
    /// search uses the former ones.
    pub fn set_content(&mut self, content: ContentIndex) {
        self.content = content;
        self.index = None;
    }

    pub fn content(&self) -> &ContentIndex {
        &self.content
    }

    /// Answers one operation that changes nothing; `Ok(None)` when it is
    /// none of these.
    pub fn look(&mut self, s: &Session, op: &str, req: &Value) -> Result<Option<Value>> {
        let answer = match op {
            "vault" => {
                let h = s.history.head().expect("open session");
                let tested = (s.state.status == RecoveryStatus::RecoveryReady)
                    .then_some(s.state.read_independently);
                json!({
                    "vaultId": s.state.vault_id, "deviceId": s.state.device_id,
                    "label": s.state.device_label, "head": h.number,
                    "headDigest": h.digest.hex(), "verifiedAt": s.state.last_verified_at,
                    "owner": s.keys.owner.is_some() && has_caps(s, caps::MANAGE),
                    "contribute": has_caps(s, caps::CONTRIBUTE),
                    "derive": has_caps(s, caps::DERIVE),
                    "recoveryEpoch": s.state.recovery_epoch,
                    "recovery": status_text(recovery(s)),
                    // What the test of the kit read, and the words for it.
                    "recoveryRead": tested.map(|alone| if alone { "independent" } else { "service" }),
                    "recoveryNote": tested.map(crate::recovery::kit_text),
                    "historyWarning": s.warning().or_else(|| s.unchecked()),
                    "root": s.state.root().hex(),
                    "name": vault_name(s).map(|n| n.name_text()),
                    // In a shared folder, the person of this device; none for
                    // the owner.
                    "person": s.own_person().map(|(name, member, role)| json!({
                        "name": name, "member": member.hex(), "role": role.word(),
                    })),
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
                                "contentType": m.content_type, "version": v.version_id.hex(),
                            }),
                            Err(e) => json!({ "error": e.message, "version": v.version_id.hex() }),
                        },
                    );
                }
                Value::Object(out)
            }
            // Which of these versions the vault still has, for the marks of
            // what was uploaded: a version that was purged is not in the
            // answer.
            "holds" => {
                let ids = req["versions"].as_array().cloned().unwrap_or_default();
                let asked: HashSet<Id> = ids
                    .iter()
                    .filter_map(|v| Id::parse_hex(v.as_str()?).ok())
                    .collect();
                let mut list = Vec::new();
                for n in s.catalog.nodes.values().filter(|n| !n.purged) {
                    for v in &n.versions {
                        if v.purged || !asked.contains(&v.version_id) {
                            continue;
                        }
                        list.push(json!({
                            "id": n.id.hex(), "name": n.name_text(), "kind": "file",
                            "version": v.version_id.hex(), "revision": v.revision,
                            "media": recipe_for(&n.name, "").map(|r| r.id),
                        }));
                    }
                }
                json!({ "holds": list })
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
                let times = trash_times(s);
                let now = (s.clock)();
                let mut out: Vec<Value> = Vec::new();
                let (sizes, all) = trashed_sizes(s);
                for n in s.catalog.nodes.values().filter(|n| !n.purged) {
                    let Some(t) = &n.trashed else { continue };
                    let at = times.get(&t.revision).copied().unwrap_or(0);
                    out.push(json!({
                    "id": n.id.hex(), "name": n.name_text(),
                    "kind": if n.kind == NodeKind::Folder { "folder" } else { "file" },
                    "from": s.catalog.display_path(t.original_parent), "at": at,
                    "trashed": t.revision,
                    // For its preview, which the vault still has.
                    "version": n.current_version().map(|v| v.version_id.hex()),
                    "media": n.current_version().and_then(|_| recipe_for(&n.name, "")).map(|r| r.id),
                    "daysLeft": (TRASH_DAYS * 86400).saturating_sub(now.saturating_sub(at)).div_ceil(86400),
                    // What the storage holds for it, every version together.
                    "size": sizes.get(&n.id).copied().unwrap_or(0),
                }));
                }
                // What went there together stands by name.
                out.sort_by_cached_key(|v| {
                    let name = v["name"].as_str().unwrap_or_default().to_lowercase();
                    (std::cmp::Reverse(v["at"].as_u64()), name)
                });
                json!({ "items": out, "size": all })
            }
            "search" => {
                let index = self.search_index(s);
                let c = index.coverage();
                let query = text(req, "query")?;
                let (hits, total) = match opt_text(req, "under") {
                    None => index.find(query, false, FOUND),
                    // Only what lies below one folder.
                    Some(folder) => {
                        let folder = Id::parse_hex(folder)?;
                        let mut hits = index.find(query, false, usize::MAX).0;
                        hits.retain(|h| above(s, h.id).any(|a| a == folder));
                        let total = hits.len();
                        hits.truncate(FOUND);
                        (hits, total)
                    }
                };
                json!({
                    "total": total,
                    "entries": hits.iter().filter_map(|h| s.catalog.nodes.get(&h.id).map(|n| {
                        let mut e = entry(n, false);
                        e["path"] = json!(h.path);
                        e["within"] = json!(h.within);
                        e["parent"] = json!(n.parent.hex());
                        e
                    })).collect::<Vec<_>>(),
                    // The list holds the first 200 of them.
                    "coverage": coverage(&c),
                })
            }
            // What an archive of some items holds, in the order of its entries:
            // a folder comes before what is in it. Nothing unreadable is left
            // out silently; it carries its error.
            "treePlan" => {
                let chosen = top_items(s, &nodes(s, req)?);
                let mut out = Vec::new();
                let mut stack: Vec<(Id, String)> = Vec::new();
                add_level(s, chosen, "", &mut stack);
                while let Some((id, path)) = stack.pop() {
                    let n = s.catalog.nodes[&id].clone();
                    if n.kind == NodeKind::Folder {
                        out.push(json!({ "path": path, "folder": true }));
                        let kids = s.catalog.children(id).into_iter();
                        let kids = kids
                            .filter(|k| !k.purged && k.trashed.is_none() && !k.is_system())
                            .map(|k| k.id)
                            .collect();
                        add_level(s, kids, &format!("{path}/"), &mut stack);
                        continue;
                    }
                    let Some(v) = n.current_version() else {
                        continue;
                    };
                    out.push(match self.secret(s, v) {
                        Ok((m, _)) => json!({
                            "path": path, "id": id.hex(), "version": v.version_id.hex(),
                            "size": m.size, "mtimeMs": m.mtime_ns / 1_000_000,
                            "segments": m.segments.iter().map(|x| x.plaintext_length).collect::<Vec<_>>(),
                        }),
                        Err(e) => json!({ "path": path, "error": e.message }),
                    });
                }
                json!({ "entries": out })
            }
            // Every file with its current version, for a check of all.
            "files" => json!({ "files": current_files(s).iter().map(|(id, path, v)| json!({
                "id": id.hex(), "path": path, "version": v.version_id.hex(),
            })).collect::<Vec<_>>() }),
            // The files whose current version is the newest, from any device.
            "recent" => {
                let times = times(s);
                let labels = labels(s);
                let mut list: Vec<(&Node, u64)> = s
                    .catalog
                    .nodes
                    .values()
                    .filter(|n| n.kind == NodeKind::File && !n.purged && !n.is_system())
                    .filter(|n| !s.catalog.in_trash(n.id))
                    .filter_map(|n| Some((&**n, n.current_version()?.revision)))
                    .collect();
                list.sort_by_key(|(n, revision)| (std::cmp::Reverse(*revision), n.id));
                list.truncate(RECENT);
                json!({ "entries": list.iter().map(|(n, revision)| {
                    let (at, device) = times.get(revision).copied().unwrap_or((0, Id::ZERO));
                    let mut e = entry(n, false);
                    e["path"] = json!(s.catalog.display_path(n.id));
                    e["parent"] = json!(n.parent.hex());
                    e["at"] = json!(at);
                    e["device"] = json!(labels.get(&device));
                    e
                }).collect::<Vec<_>>() })
            }
            "preflight" => preflight(s, req)?,
            "folderPlacement" => crate::placement::show(s, req)?,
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
    let mut by_key: HashMap<&str, usize> = HashMap::new();
    for (i, x) in have.iter().enumerate() {
        by_key.entry(&x.0).or_insert(i);
    }
    let by_name: HashMap<&[u8], usize> = have
        .iter()
        .enumerate()
        .map(|(i, x)| (&x.1[..], i))
        .collect();
    let list = req["names"].as_array().cloned().unwrap_or_default();
    let mut batch: HashMap<String, Vec<(&str, &Value)>> = HashMap::new();
    let mut out = Vec::new();
    for (i, name) in list.iter().enumerate() {
        let Some(name) = name.as_str() else { continue };
        if let Err(p) = names::check(name.as_bytes()) {
            out.push((
                None,
                json!({ "name": name, "state": "invalid", "reason": p.text() }),
            ));
            continue;
        }
        let key = names::collision_key(name);
        let source = &req["sources"][i];
        let chosen = batch.entry(key.clone()).or_default();
        if chosen.iter().any(|(n, from)| *n == name || *from != source) {
            out.push((None, json!({ "name": name, "state": "duplicate" })));
            continue;
        }
        chosen.push((name, source));
        let there = by_name
            .get(name.as_bytes())
            .or_else(|| by_key.get(&key[..]));
        let answer = match there.map(|i| &have[*i]) {
            None => json!({ "name": name, "state": "ok" }),
            Some((_, exact, id, kind)) => json!({
                "name": name,
                "state": if exact == name.as_bytes() { "identical" } else { "similar" },
                "existing": { "id": id.hex(), "name": String::from_utf8_lossy(exact),
                              "kind": if *kind == NodeKind::Folder { "folder" } else { "file" },
                              // What a new version would follow: `expects` of its upload.
                              "version": s.catalog.nodes[id].current_version().map(|v| v.version_id.hex()) },
            }),
        };
        out.push((Some((key, name)), answer));
    }
    let names = out.into_iter().map(|(at, mut answer)| {
        if let Some((key, name)) = at {
            let others = batch[&key].iter().map(|x| x.0).filter(|n| *n != name);
            let alike: Vec<&str> = others.collect();
            if !alike.is_empty() {
                answer["alike"] = json!(alike);
            }
        }
        answer
    });
    Ok(json!({ "names": names.collect::<Vec<_>>() }))
}

/// The names in `alike` that fold as `name` does: those of the same source
/// folder that preflight allowed beside it.
pub fn alike(req: &Value, name: &str) -> Vec<Vec<u8>> {
    let key = names::collision_key(name);
    let list = req["alike"].as_array().into_iter().flatten();
    list.filter_map(|v| v.as_str())
        .filter(|n| names::collision_key(n) == key)
        .map(|n| n.as_bytes().to_vec())
        .collect()
}

/// Answers one operation that changes the vault.
fn change(s: &mut Session, op: &str, req: &Value) -> Result<Option<Value>> {
    let answer = match op {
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
            let beside = alike(req, &name);
            let n = commit(s, &[], |s| {
                destination(s, folder)?;
                s.check_name(folder, name.as_bytes(), None, &beside)?;
                let mut op = Operation::new(OpKind::CreateFolder, id);
                op.parent_id = Some(folder);
                op.name = Some(name.as_bytes().to_vec());
                Ok(op)
            })?;
            json!({ "id": id.hex(), "revision": n })
        }
        // The folders of a whole drop in one signed revision. Each path is
        // below `id`; a folder that exists is used. A path that cannot be
        // made has a reason instead, and so have those below it.
        "newFolders" => {
            let top = node(s, req)?.id;
            let paths: Vec<Vec<String>> = serde_json::from_value(req["paths"].clone())
                .map_err(|_| ArchiveError::invalid("the request needs a list of paths"))?;
            let mut made = Vec::new();
            let revision = commit_all(s, &[], |s| {
                let (ops, answers) = plan_folders(s, top, &paths);
                made = answers;
                Ok(ops)
            })?;
            json!({ "folders": made, "revision": revision })
        }
        "placeFolder" => crate::placement::set(s, req)?,
        "nameVault" => {
            if !has_caps(s, caps::MANAGE) {
                return Err(ArchiveError::invalid(
                    "only a device with full access names the vault",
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
            // Those whose name is taken there and that go in all the same:
            // the same name gets a number, one that is only alike stays.
            let both: HashSet<Id> = req["keepBoth"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| Id::parse_hex(v.as_str()?).ok())
                .collect();
            let n = commit_all(s, &[], |s| {
                destination(s, folder)?;
                let mut taken = HashSet::new();
                let mut names: HashMap<String, Vec<u8>> = HashMap::new();
                if !both.is_empty() {
                    for (key, name, id, _) in siblings(s, folder) {
                        if !ids.contains(&id) {
                            names.insert(key, name);
                        }
                    }
                    for id in ids.iter().filter(|id| !both.contains(id)) {
                        let n = &s.catalog.nodes[id];
                        names.insert(names::collision_key(&n.name_text()), n.name.clone());
                    }
                }
                let mut ops = Vec::new();
                for id in &ids {
                    if s.catalog.is_ancestor_or_self(*id, folder) {
                        return Err(ArchiveError::invalid("a folder cannot move into itself"));
                    }
                    let name = present(s, *id)?.name.clone();
                    if both.contains(id) {
                        let mut op = Operation::new(OpKind::Move, *id);
                        op.parent_id = Some(folder);
                        ops.push(op);
                        let key = names::collision_key(&String::from_utf8_lossy(&name));
                        if names.get(&key) == Some(&name) {
                            let all = names.keys().cloned().collect();
                            let free = numbered(&String::from_utf8_lossy(&name), &all);
                            names.insert(names::collision_key(&free), free.clone().into());
                            let mut op = Operation::new(OpKind::Rename, *id);
                            op.name = Some(free.into_bytes());
                            ops.push(op);
                        } else {
                            names.insert(key, name);
                        }
                        continue;
                    }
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
        // Back to the original folder, or into `folder`: all of the items, or
        // with `onlyGone` those whose own folder is gone. Without a folder
        // that is an error with FOLDER_GONE in front, so that nothing lands
        // where nobody looks for it. With `keepBoth`, an item whose name is
        // taken comes back with a number in its name.
        "untrashItem" => {
            let ids = nodes(s, req)?;
            let into = match opt_text(req, "folder") {
                Some(t) => Some(node(s, &json!({ "id": t }))?.id),
                None => None,
            };
            let only_gone = req["onlyGone"].as_bool().unwrap_or(false);
            let both = req["keepBoth"].as_bool().unwrap_or(false);
            let n = commit_all(s, &[], |s| untrash(s, &ids, into, only_gone, both))?;
            json!({ "revision": n })
        }
        // Deletes an item of the trash for good. What the owner confirmed
        // are the items as the trash showed them: `trashed` names the revision
        // that moved each there, else those that this session shows. The
        // answer names the versions that are gone in `purged`, so that the
        // caller can ask the service to drop their derivatives.
        "purgeItem" => {
            // A version that is not the current one goes alone.
            if opt_text(req, "version").is_some() {
                let (node, v) = version(s, req)?;
                let n = commit(s, &[], |s| {
                    let now = present(s, node.id)?.current_version();
                    if now.is_some_and(|c| c.version_id == v.version_id) {
                        return Err(ArchiveError::invalid(
                            "this is the current version; make another one current first",
                        ));
                    }
                    let mut op = Operation::new(OpKind::Purge, node.id);
                    op.version_id = Some(v.version_id);
                    Ok(op)
                })?;
                return Ok(Some(
                    json!({ "revision": n, "purged": [v.version_id.hex()] }),
                ));
            }
            let ids = nodes(s, req)?;
            let mut confirmed = Vec::new();
            for (i, id) in ids.iter().enumerate() {
                let shown = match &req["trashed"] {
                    Value::Array(list) => list.get(i).and_then(Value::as_u64),
                    one => one.as_u64().filter(|_| ids.len() == 1),
                };
                let now = present(s, *id)?.trashed.as_ref().map(|t| t.revision);
                confirmed.push((*id, shown.or(now).ok_or_else(restored)?));
            }
            let mut purged = Vec::new();
            let n = commit_all(s, &[], |s| {
                for (id, at) in &confirmed {
                    match &present(s, *id)?.trashed {
                        Some(t) if t.revision == *at => {}
                        _ => return Err(restored()),
                    }
                }
                // What is in a folder goes with it.
                let op = |id: &Id| Operation::new(OpKind::Purge, *id);
                let top = top_items(s, &ids);
                purged = top.iter().flat_map(|id| retained_below(s, *id)).collect();
                Ok(top.iter().map(op).collect())
            })?;
            let purged: Vec<String> = purged.iter().map(Id::hex).collect();
            json!({ "revision": n, "purged": purged })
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
        _ => return Ok(None),
    };
    Ok(Some(answer))
}

/// The operations that bring items back from the trash.
fn untrash(
    s: &Session,
    ids: &[Id],
    into: Option<Id>,
    only_gone: bool,
    both: bool,
) -> Result<Vec<Operation>> {
    if let Some(f) = into {
        destination(s, f)?;
    }
    let mut taken = HashSet::new();
    let mut there: HashMap<Id, HashMap<String, Vec<u8>>> = HashMap::new();
    let mut ops = Vec::new();
    for id in ids {
        let n = present(s, *id)?;
        let t = n
            .trashed
            .as_ref()
            .ok_or_else(|| ArchiveError::invalid("the item is not in the trash"))?;
        let home = t.original_parent;
        let gone = !comes_back(s, home, ids);
        let mut op = Operation::new(OpKind::RestoreFromTrash, *id);
        let parent = match into {
            Some(f) if gone || !only_gone => {
                op.parent_id = Some(f);
                f
            }
            _ if gone => {
                return Err(ArchiveError::missing(format!(
                    "{FOLDER_GONE}: the folder that held {} is gone; choose a folder to restore it into",
                    n.name_text()
                )))
            }
            _ => home,
        };
        ops.push(op);
        if !both {
            s.check_name(parent, &n.name, Some(*id), &[])?;
            alone(&mut taken, parent, &n.name)?;
            continue;
        }
        let names = there.entry(parent).or_insert_with(|| {
            let all = siblings(s, parent).into_iter();
            all.map(|(key, name, ..)| (key, name)).collect()
        });
        let key = names::collision_key(&n.name_text());
        if names.get(&key) == Some(&n.name) {
            let free = numbered(&n.name_text(), &names.keys().cloned().collect());
            names.insert(names::collision_key(&free), free.clone().into());
            let mut op = Operation::new(OpKind::Rename, *id);
            op.name = Some(free.into_bytes());
            ops.push(op);
        } else {
            names.insert(key, n.name.clone());
        }
    }
    Ok(ops)
}

/// Whether a folder is in the live tree once `ids` are back from the trash.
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

/// What a plan for the folders of a drop answers for each path.
type Made = Vec<Value>;

fn plan_folders(s: &Session, top: Id, paths: &[Vec<String>]) -> (Vec<Operation>, Made) {
    type Below = HashMap<String, Vec<(Vec<u8>, Id, NodeKind)>>;
    // The names of each source folder: those may stand beside each other.
    let mut beside: HashMap<&[String], HashSet<&str>> = HashMap::new();
    for path in paths {
        for depth in 1..=path.len() {
            let names = beside.entry(&path[..depth - 1]).or_default();
            names.insert(&path[depth - 1]);
        }
    }
    let mut order: Vec<usize> = (0..paths.len()).collect();
    order.sort_by_key(|i| paths[*i].len());
    let mut known: HashMap<&[String], std::result::Result<Id, String>> = HashMap::new();
    known.insert(&[], Ok(top));
    let mut inside: HashMap<Id, Below> = HashMap::new();
    let mut ops = Vec::new();
    for i in order {
        let path = &paths[i][..];
        for depth in 1..=path.len() {
            if known.contains_key(&path[..depth]) {
                continue;
            }
            let name = &path[depth - 1];
            let made = known[&path[..depth - 1]].clone().and_then(|parent| {
                names::check(name.as_bytes()).map_err(|p| p.text().to_string())?;
                let have = inside.entry(parent).or_insert_with(|| {
                    let mut all = Below::new();
                    for (key, name, id, kind) in siblings(s, parent) {
                        all.entry(key).or_default().push((name, id, kind));
                    }
                    all
                });
                let have = have.entry(names::collision_key(name)).or_default();
                match have.iter().find(|x| x.0 == name.as_bytes()) {
                    Some((_, id, NodeKind::Folder)) => return Ok(*id),
                    Some(_) => return Err(format!("{name} is in the way")),
                    None => {}
                }
                let allowed = &beside[&path[..depth - 1]];
                let other = |x: &&(Vec<u8>, Id, NodeKind)| {
                    x.2 != NodeKind::Folder
                        || !std::str::from_utf8(&x.0).is_ok_and(|n| allowed.contains(n))
                };
                if let Some((n, ..)) = have.iter().find(other) {
                    return Err(format!("{} is in the way", String::from_utf8_lossy(n)));
                }
                let id = Id::random();
                let mut op = Operation::new(OpKind::CreateFolder, id);
                op.parent_id = Some(parent);
                op.name = Some(name.as_bytes().to_vec());
                ops.push(op);
                have.push((name.as_bytes().to_vec(), id, NodeKind::Folder));
                Ok(id)
            });
            known.insert(&path[..depth], made);
        }
    }
    let answers = paths
        .iter()
        .map(|p| match &known[&p[..]] {
            Ok(id) => json!({ "id": id.hex() }),
            Err(reason) => json!({ "reason": reason }),
        })
        .collect();
    (ops, answers)
}

/// Puts the items of one folder of an archive on the stack, each with a path
/// that every system can unpack: no separator inside a name, no name that
/// leads out, and no two that are alike.
fn add_level(s: &Session, ids: Vec<Id>, above: &str, stack: &mut Vec<(Id, String)>) {
    let mut nodes: Vec<&Node> = ids.iter().filter_map(|i| s.catalog.node(*i)).collect();
    nodes.sort_by_key(|n| (n.name.clone(), n.id));
    let mut taken = HashSet::new();
    let mut level = Vec::new();
    for n in nodes {
        let mut name: String = n
            .name_text()
            .chars()
            .map(|c| {
                if c.is_control() || c == '/' || c == '\\' {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        if name.is_empty() || name == "." || name == ".." {
            name = "_".repeat(name.len().max(1));
        }
        if !taken.insert(names::collision_key(&name)) {
            name = numbered(&name, &taken);
            taken.insert(names::collision_key(&name));
        }
        level.push((n.id, format!("{above}{name}")));
    }
    stack.extend(level.into_iter().rev());
}

/// The items among `ids` that are not inside another one of them.
pub fn top_items(s: &Session, ids: &[Id]) -> Vec<Id> {
    let all: HashSet<Id> = ids.iter().copied().collect();
    ids.iter()
        .copied()
        .filter(|id| !above(s, *id).any(|a| all.contains(&a)))
        .collect()
}

/// The folders above an item, the nearest first.
pub fn above(s: &Session, id: Id) -> impl Iterator<Item = Id> + '_ {
    let up = move |id: Id| s.catalog.nodes.get(&id).map(|n| n.parent);
    // Longer than any path: a verified catalog has no cycle.
    std::iter::successors(up(id), move |a| up(*a).filter(|b| b != a)).take(4096)
}

/// The stored bytes of each trashed item with everything in it, and of the
/// whole trash.
fn trashed_sizes(s: &Session) -> (HashMap<Id, u64>, u64) {
    let trashed: HashSet<Id> = s
        .catalog
        .nodes
        .values()
        .filter(|n| !n.purged && n.trashed.is_some())
        .map(|n| n.id)
        .collect();
    let mut sizes = HashMap::new();
    let mut all = 0;
    if trashed.is_empty() {
        return (sizes, all);
    }
    for n in s.catalog.nodes.values().filter(|n| !n.purged) {
        let own: u64 = n
            .versions
            .iter()
            .filter(|v| !v.purged)
            .filter_map(|v| s.archive.manifests.get(&v.manifest_digest))
            .flat_map(|m| &m.manifest.segments)
            .map(|x| x.ciphertext_length)
            .sum();
        if own == 0 {
            continue;
        }
        let mut inside = false;
        for id in std::iter::once(n.id).chain(above(s, n.id)) {
            if trashed.contains(&id) {
                *sizes.entry(id).or_default() += own;
                inside = true;
            }
        }
        if inside {
            all += own;
        }
    }
    (sizes, all)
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

/// The time from which the days in the trash count, for what a revision
/// moved there: the latest one of the chain up to it. A device that signs an
/// earlier time than the revisions before it gains nothing.
pub fn trash_times(s: &Session) -> HashMap<u64, u64> {
    let now = (s.clock)();
    let mut latest = 0;
    s.history
        .chain
        .iter()
        .map(|&i| &s.history.nodes[i])
        .filter_map(|n| {
            let r = s.archive.revisions.get(&n.digest)?;
            // A time in the future says nothing.
            if r.revision.created_at <= now {
                latest = latest.max(r.revision.created_at);
            }
            Some((n.number, latest))
        })
        .collect()
}

/// The name that the owner gave to the vault.
pub fn name_of_vault(s: &Session) -> Option<String> {
    vault_name(s).map(Node::name_text)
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
        .node(id)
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
        .node(id)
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
        "conflict": crate::conflict::is_conflict(&n.name_text()),
        "media": v.and_then(|_| recipe_for(&n.name, "")).map(|r| r.id),
    })
}

/// Every file that is not in the trash, with its path and its current
/// version, in the order of the paths.
pub fn current_files(s: &Session) -> Vec<(Id, String, VersionEntry)> {
    let mut list: Vec<_> = (s.catalog.nodes.values())
        .filter(|n| n.kind == NodeKind::File && !n.purged && !n.is_system())
        .filter(|n| !s.catalog.in_trash(n.id))
        .filter_map(|n| {
            let v = n.current_version()?.clone();
            Some((n.id, s.catalog.display_path(n.id), v))
        })
        .collect();
    list.sort_by(|a, b| a.1.cmp(&b.1));
    list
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

/// The same for several operations that are one signed revision. Without any
/// operation nothing is signed.
pub fn commit_all(
    s: &mut Session,
    staged: &[StagedVersion],
    mut build: impl FnMut(&mut Session) -> Result<Vec<Operation>>,
) -> Result<u64> {
    let mut attempt = 0;
    loop {
        let ops = build(s)?;
        if ops.is_empty() {
            return Ok(s.head().0);
        }
        match s.commit(ops, staged) {
            Ok(n) => return Ok(n),
            Err(e) if e.message.contains("staleHead") && attempt < 3 => {
                attempt += 1;
                s.reload()?;
            }
            Err(e) if is_pending(&e) => return Err(e),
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
                crate::sharing::Label::parse(&String::from_utf8_lossy(&label)).shown(),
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
