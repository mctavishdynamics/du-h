//! A move of files and folders from one vault to another, for a folder that
//! becomes a shared one. Each file is read and checked in its vault, sealed
//! again under the keys of the other one, read back there and compared. The
//! source goes to the trash last, and only what is proven at the other side.
//!
//! The identifiers of the copies are chosen before the first of them is
//! written, so that a move which goes on after a stop finds what it made and
//! never makes it twice.

use std::collections::{HashMap, HashSet};
use std::io::Read;

use drive_archive::archive::Archive;
use drive_archive::catalog::{Node, NodeKind, VersionEntry};
use drive_archive::crypto::Identity;
use drive_archive::model::{Manifest, ManifestSecret, OpKind, Operation};
use drive_archive::{names, ArchiveError, Digest, Id};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::view::{numbered, siblings, top_items};
use crate::{Result, Session, StagedVersion};

mod hex_id {
    use super::*;
    use serde::{de::Error, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(id: &Id, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&id.hex())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Id, D::Error> {
        Id::parse_hex(&String::deserialize(d)?).map_err(|e| D::Error::custom(e.message))
    }
}

mod ids {
    use super::*;
    use serde::{de::Error, Deserializer, Serializer};

    pub fn serialize<'a, S: Serializer>(
        ids: impl IntoIterator<Item = &'a Id>,
        s: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        s.collect_seq(ids.into_iter().map(|i| i.hex()))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<Id>, D::Error> {
        let list = Vec::<String>::deserialize(d)?;
        list.iter()
            .map(|i| Id::parse_hex(i).map_err(|e| D::Error::custom(e.message)))
            .collect()
    }
}

/// An identifier that can be absent, as a list of none or one.
mod maybe {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(id: &Option<Id>, s: S) -> std::result::Result<S::Ok, S::Error> {
        ids::serialize(id, s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> std::result::Result<Option<Id>, D::Error> {
        Ok(ids::deserialize(d)?.pop())
    }
}

/// One file or folder of a move.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    #[serde(with = "hex_id")]
    pub source: Id,
    /// The copy, and the folder that receives it.
    #[serde(with = "hex_id")]
    pub copy: Id,
    #[serde(with = "hex_id")]
    pub parent: Id,
    pub name: Vec<u8>,
    /// The version to copy; none for a folder.
    #[serde(with = "maybe")]
    pub version: Option<Id>,
    pub mtime_ns: Option<i64>,
    pub size: u64,
    /// It is proven at the other side: a folder is there, or this version of a
    /// file was read back.
    pub done: bool,
}

/// A move as its owner keeps it between two steps. It holds names, so it is
/// written only sealed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Move {
    #[serde(with = "hex_id")]
    pub from: Id,
    #[serde(with = "hex_id")]
    pub to: Id,
    /// What was chosen, without what lies in another chosen folder.
    #[serde(with = "ids")]
    pub tops: Vec<Id>,
    #[serde(with = "hex_id")]
    pub dest: Id,
    /// Only copy: the source stays where it is.
    pub keep_source: bool,
    /// Every folder before what lies in it.
    pub items: Vec<Item>,
}

/// What a look at the source found after a part of the move was done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    Nothing,
    /// Files or folders that are not proven at the other side yet.
    More,
}

fn live(s: &Session, id: Id) -> Option<&Node> {
    let n = s.catalog.nodes.get(&id)?;
    (!n.purged && !n.is_system() && !s.catalog.in_trash(id)).then_some(n)
}

/// Plans the move of `chosen` into the folder `dest` of the other vault. With
/// `becomes` the one chosen folder becomes `dest` itself: what lies in it goes
/// there, and no folder of its name is made.
pub fn plan(
    source: &Session,
    chosen: &[Id],
    to: &Session,
    dest: Id,
    keep_source: bool,
    becomes: bool,
) -> Result<Move> {
    if source.state.vault() == to.state.vault() {
        return Err(ArchiveError::invalid(
            "the files are in this vault already; move them there",
        ));
    }
    let folder = |id| {
        to.catalog
            .nodes
            .get(&id)
            .is_some_and(|n| n.kind == NodeKind::Folder && !n.purged && !to.catalog.in_trash(id))
    };
    if !folder(dest) {
        return Err(ArchiveError::missing(
            "the folder for the files is not there",
        ));
    }
    for id in chosen {
        if *id == source.state.root() || live(source, *id).is_none() {
            return Err(ArchiveError::missing(
                "a chosen file or folder is not in the vault",
            ));
        }
    }
    let mut m = Move {
        from: source.state.vault(),
        to: to.state.vault(),
        tops: top_items(source, chosen),
        dest,
        keep_source,
        items: Vec::new(),
    };
    if becomes {
        let one = match m.tops[..] {
            [id] => &source.catalog.nodes[&id],
            _ => return Err(ArchiveError::invalid("choose one folder")),
        };
        if one.kind != NodeKind::Folder {
            return Err(ArchiveError::invalid("choose a folder"));
        }
        m.items.push(Item {
            source: one.id,
            copy: dest,
            parent: dest,
            name: one.name.clone(),
            version: None,
            mtime_ns: None,
            size: 0,
            done: true,
        });
    }
    m.look(source)?;
    Ok(m)
}

impl Move {
    /// Brings the list up to date with the source as it is now. What is new
    /// or has a newer version there is copied too, before anything goes to
    /// the trash.
    pub fn look(&mut self, source: &Session) -> Result<Left> {
        let mut at: HashMap<Id, usize> = HashMap::new();
        for (n, i) in self.items.iter().enumerate() {
            at.insert(i.source, n);
        }
        let mut next: Vec<(Id, Id)> = self
            .tops
            .iter()
            .rev()
            .filter(|t| live(source, **t).is_some())
            .map(|t| (*t, self.dest))
            .collect();
        let mut open = false;
        while let Some((id, parent)) = next.pop() {
            let n = &source.catalog.nodes[&id];
            let version = n.current_version();
            if n.kind == NodeKind::File && version.is_none() {
                return Err(ArchiveError::invalid(format!(
                    "{} has no current version; restore or remove it first",
                    source.catalog.display_path(id)
                )));
            }
            let (size, mtime_ns) = match version {
                Some(v) => {
                    let s = secret(source, v)?.1;
                    (s.size, Some(s.mtime_ns))
                }
                None => (0, n.mtime_ns),
            };
            let version = version.map(|v| v.version_id);
            let copy = match at.get(&id) {
                Some(&k) => {
                    let i = &mut self.items[k];
                    if i.version != version {
                        (i.version, i.size, i.mtime_ns, i.done) = (version, size, mtime_ns, false);
                    }
                    open |= !i.done;
                    i.copy
                }
                None => {
                    let copy = Id::random();
                    at.insert(id, self.items.len());
                    self.items.push(Item {
                        source: id,
                        copy,
                        parent,
                        name: n.name.clone(),
                        version,
                        mtime_ns,
                        size,
                        done: false,
                    });
                    open = true;
                    copy
                }
            };
            for c in source.catalog.children(id).into_iter().rev() {
                if !c.purged && c.trashed.is_none() && !c.is_system() {
                    next.push((c.id, copy));
                }
            }
        }
        Ok(if open { Left::More } else { Left::Nothing })
    }

    /// The first item that is not proven yet.
    pub fn next(&self) -> Option<usize> {
        self.items.iter().position(|i| !i.done)
    }

    /// Files and bytes, in all and those that are done.
    pub fn counts(&self) -> (u64, u64, u64, u64) {
        let mut c = (0, 0, 0, 0);
        for i in self.items.iter().filter(|i| i.version.is_some()) {
            c.0 += 1;
            c.1 += i.size;
            if i.done {
                c.2 += 1;
                c.3 += i.size;
            }
        }
        c
    }

    /// The change that puts the source into the trash, against the present
    /// head of `source`. None when something there is not copied yet.
    pub fn trash(&mut self, source: &Session) -> Result<Option<Vec<Operation>>> {
        if self.look(source)? == Left::More {
            return Ok(None);
        }
        if self.keep_source {
            return Ok(Some(Vec::new()));
        }
        let there = self.tops.iter().filter(|t| live(source, **t).is_some());
        Ok(Some(
            there.map(|t| Operation::new(OpKind::Trash, *t)).collect(),
        ))
    }
}

fn secret<'a>(
    s: &'a Session,
    v: &VersionEntry,
) -> Result<(&'a Manifest, ManifestSecret, Identity)> {
    let m = s.archive.version_manifest(v, &s.history)?;
    let key = s.archive.version_key(m, &s.device_keyring())?;
    let secret = m.manifest.open_secret(&key)?;
    Ok((&m.manifest, secret, key))
}

/// The plaintext of a version, one checked segment after the other.
struct Plain<'a> {
    archive: &'a Archive,
    manifest: &'a Manifest,
    secret: ManifestSecret,
    key: Identity,
    next: usize,
    part: Zeroizing<Vec<u8>>,
    given: usize,
    hash: blake3::Hasher,
    /// The refusal of the archive, which a reader cannot carry.
    problem: Option<ArchiveError>,
}

impl<'a> Plain<'a> {
    fn of(s: &'a Session, v: &VersionEntry) -> Result<Self> {
        let (manifest, secret, key) = secret(s, v)?;
        Ok(Self {
            archive: &s.archive,
            manifest,
            secret,
            key,
            next: 0,
            part: Zeroizing::default(),
            given: 0,
            hash: blake3::Hasher::new(),
            problem: None,
        })
    }

    /// The next segment, or none at the end.
    fn segment(&mut self) -> Result<Option<Zeroizing<Vec<u8>>>> {
        let i = self.next;
        let (Some(segment), Some(secret)) =
            (self.manifest.segments.get(i), self.secret.segments.get(i))
        else {
            return Ok(None);
        };
        let bytes = self
            .archive
            .fetch_segment(segment)
            .into_bytes(&segment.object_id)?;
        let plain = Archive::open_segment(&bytes, segment, secret, &self.key)?;
        self.hash.update(&plain);
        self.next += 1;
        Ok(Some(plain))
    }

    /// Checks the whole file, once every segment was read.
    fn end(&self) -> Result<Digest> {
        let digest = Digest(*self.hash.finalize().as_bytes());
        if self.next != self.manifest.segments.len() || digest != self.secret.file_digest {
            return Err(ArchiveError::auth(
                "the version does not match its whole-file digest",
            ));
        }
        Ok(digest)
    }
}

impl Read for Plain<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.given == self.part.len() {
            match self.segment() {
                Ok(Some(p)) => (self.part, self.given) = (p, 0),
                Ok(None) => return Ok(0),
                Err(e) => {
                    let text = e.message.clone();
                    self.problem = Some(e);
                    return Err(std::io::Error::other(text));
                }
            }
        }
        let n = buf.len().min(self.part.len() - self.given);
        buf[..n].copy_from_slice(&self.part[self.given..self.given + n]);
        self.given += n;
        Ok(n)
    }
}

fn entry(s: &Session, node: Id, version: Id) -> Result<&VersionEntry> {
    s.catalog
        .nodes
        .get(&node)
        .and_then(|n| n.versions.iter().find(|v| v.version_id == version))
        .ok_or_else(|| ArchiveError::missing("the version is no longer in the vault"))
}

/// Whether the copy of a file is at the other side with this content already.
/// It says nothing of what storage holds; see [`verify`].
pub fn is_there(source: &Session, to: &Session, item: &Item) -> Result<bool> {
    let Some(version) = item.version else {
        return Ok(to.catalog.nodes.contains_key(&item.copy));
    };
    Ok(copied(source, to, item, version)?.is_some())
}

/// The retained version of the copy that says it has the content of the
/// source. Somebody else may have put a newer one over it since.
fn copied<'a>(
    source: &Session,
    to: &'a Session,
    item: &Item,
    version: Id,
) -> Result<Option<&'a VersionEntry>> {
    let (_, a, _) = secret(source, entry(source, item.source, version)?)?;
    let there = to.catalog.nodes.get(&item.copy).filter(|n| !n.purged);
    let versions = there.map_or(&[][..], |n| &n.versions[..]);
    for v in versions.iter().rev().filter(|v| !v.purged) {
        let (_, b, _) = secret(to, v)?;
        if (a.size, a.file_digest) == (b.size, b.file_digest) {
            return Ok(Some(v));
        }
    }
    Ok(None)
}

/// Seals the version of an item under the keys of the other vault. Nothing
/// decrypted leaves the memory of this process.
pub fn stage(source: &Session, to: &Session, item: &Item) -> Result<StagedVersion> {
    let version = item
        .version
        .ok_or_else(|| ArchiveError::invalid("a folder has no content"))?;
    let mut plain = Plain::of(source, entry(source, item.source, version)?)?;
    let name = String::from_utf8_lossy(&item.name).into_owned();
    let staged = to.stage_stream(&mut plain, item.size, item.mtime_ns.unwrap_or(0), &name);
    if let Some(e) = plain.problem.take() {
        return Err(e);
    }
    let staged = staged?;
    // `stage_stream` can stop at the size without the end of the last read.
    plain.end()?;
    Ok(staged)
}

/// The change that makes an item visible at the other side; none when it is.
/// A name that is taken there gets a number.
pub fn add(to: &Session, item: &Item, staged: Option<&StagedVersion>) -> Result<Vec<Operation>> {
    if let Some(n) = to.catalog.nodes.get(&item.copy) {
        if n.purged || to.catalog.in_trash(item.copy) {
            return Err(ArchiveError::invalid(format!(
                "someone removed {} at the destination while the move went on; nothing more was moved",
                to.catalog.display_path(item.copy)
            )));
        }
        let Some(v) = staged else {
            return Ok(Vec::new());
        };
        if n.versions.iter().any(|x| x.version_id == v.version_id) {
            return Ok(Vec::new());
        }
        let mut op = Operation::new(OpKind::AddVersion, item.copy);
        op.version_id = Some(v.version_id);
        op.manifest_digest = Some(v.manifest_digest);
        return Ok(vec![op]);
    }
    let kind = match item.version {
        Some(_) => OpKind::CreateFile,
        None => OpKind::CreateFolder,
    };
    let mut op = Operation::new(kind, item.copy);
    op.parent_id = Some(item.parent);
    let name = String::from_utf8_lossy(&item.name).into_owned();
    let taken: HashSet<String> = siblings(to, item.parent).into_iter().map(|x| x.0).collect();
    op.name = Some(if taken.contains(&names::collision_key(&name)) {
        numbered(&name, &taken).into_bytes()
    } else {
        item.name.clone()
    });
    match staged {
        Some(v) => {
            op.version_id = Some(v.version_id);
            op.manifest_digest = Some(v.manifest_digest);
        }
        None => op.mtime_ns = item.mtime_ns,
    }
    Ok(vec![op])
}

/// Reads the copy back from the other side and compares its content with the
/// version that was moved.
pub fn verify(source: &Session, to: &Session, item: &Item) -> Result<()> {
    let version = item
        .version
        .ok_or_else(|| ArchiveError::invalid("a folder has no content"))?;
    let (_, wanted, _) = secret(source, entry(source, item.source, version)?)?;
    let there = copied(source, to, item, version)?
        .ok_or_else(|| ArchiveError::missing("the copy is not at the destination"))?;
    let mut plain = Plain::of(to, there)?;
    while plain.segment()?.is_some() {}
    if plain.end()? != wanted.file_digest || plain.secret.size != wanted.size {
        return Err(ArchiveError::auth(
            "the copy has another content than the source; the source was not touched",
        ));
    }
    Ok(())
}
