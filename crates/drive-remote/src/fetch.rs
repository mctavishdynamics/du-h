//! A file that the server downloads from the web straight into the vault. The
//! client asks what is at a link, makes a version key for each file and gives
//! the fetcher the public half, and keeps the rest in a record at the service
//! that only devices of the vault open. When the files have arrived, any
//! device of the vault signs them into it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::result::Result as Std;

use drive_archive::catalog::VersionEntry;
use drive_archive::crypto::{self, Identity, Recipient};
use drive_archive::model::{caps, segment_object_bound, Manifest, OpKind, Operation};
use drive_archive::{names, ArchiveError, Digest, Id};
use drive_client::content::{extract_for, CONTENT_INDEX};
use drive_client::media::{beside_previews, recipe_for};
use drive_client::store::is_pending;
use drive_client::view::{commit_all, destination, has_caps, numbered, siblings};
use drive_client::{Session, SourceHashes, StagedVersion};
use drive_protocol::fetch::{
    self as sealed, Consent, Entry, Facts, Found, Look, Order, OrderFile, Record, RecordFile,
    Source, Stored, FACTS_BYTES, LINK_BYTES, SEALED_BYTES, SEGMENT_BYTES,
};
use drive_protocol::{self as wire};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::{Failure, RemoteStore, Result, JSON_LIMIT};

fn invalid(why: impl Into<String>) -> ArchiveError {
    ArchiveError::invalid(why)
}

/// Why the server does not download, in words for a person.
pub fn why(code: &str) -> Option<&'static str> {
    Some(match code {
        "noFetcher" => "This server does not download from the web.",
        "fetcherBusy" => "The server downloads as much as it can now. Try again later.",
        "linkSlow" => "The website takes too long to answer. Try again later.",
        "fetchTaken" => "Another device is saving this download now.",
        "quotaExceeded" => sealed::why("quotaExceeded"),
        _ => return None,
    })
}

fn told(f: Failure) -> ArchiveError {
    match f.code().and_then(why) {
        Some(w) => invalid(w),
        None => f.into_error(),
    }
}

const TOO_MANY: &str = "It holds more files than the server can unzip at once.";

// -- what is at a link ---------------------------------------------------------------

/// A question about a link, or about a ZIP file of the vault. The key for the
/// answer exists only here.
pub struct Looking {
    reply: Identity,
    /// The ZIP file of the vault, with its name.
    of: Option<(Source, String)>,
}

/// The version that a source names, while it is in the vault.
fn version_at<'a>(s: &'a Session, of: &Source) -> Result<(&'a str, &'a VersionEntry)> {
    let gone = || invalid("The ZIP file is no longer in the vault.");
    let node = s.catalog.nodes.get(&Id::parse_hex(&of.node)?);
    let node = node.filter(|n| !n.purged).ok_or_else(gone)?;
    let id = Id::parse_hex(&of.version)?;
    let v = node.versions.iter().find(|v| v.version_id == id);
    let name = std::str::from_utf8(&node.name).map_err(|_| gone())?;
    Ok((name, v.ok_or_else(gone)?))
}

/// Lends the key of that one version.
fn lend(s: &Session, of: &Source) -> Result<Stored> {
    let v = version_at(s, of)?.1;
    let m = s.archive.version_manifest(v, &s.history)?;
    let key = s.archive.version_key(m, &s.device_keyring())?;
    Ok(Stored {
        vault: s.state.vault().hex(),
        version: of.version.clone(),
        manifest: m.digest.hex(),
        key: secret_text(&key),
    })
}

/// What the person agreed to on this device, for one download.
fn agree(s: &Session, of: &Source, fetch: Id) -> Result<Consent> {
    let (node, version) = (Id::parse_hex(&of.node)?, Id::parse_hex(&of.version)?);
    let message = sealed::consent_message(s.state.vault(), node, version, fetch);
    Ok(Consent {
        device: s.state.device().hex(),
        key: hex::encode(s.keys.device.public()),
        signature: hex::encode(s.keys.device.sign(&message)),
    })
}

/// Whether a device that may read and add files now signed this.
fn agreed(s: &Session, of: &Source, c: &Consent, fetch: Id) -> Result<bool> {
    let (node, version) = (Id::parse_hex(&of.node)?, Id::parse_hex(&of.version)?);
    let message = sealed::consent_message(s.state.vault(), node, version, fetch);
    let (mut key, mut signature) = ([0; 32], [0; 64]);
    if hex::decode_to_slice(&c.key, &mut key).is_err()
        || hex::decode_to_slice(&c.signature, &mut signature).is_err()
        || crypto::verify(&key, &message, &signature).is_err()
    {
        return Ok(false);
    }
    let device = Id::parse_hex(&c.device)?;
    let need = caps::READ | caps::CONTRIBUTE;
    Ok(s.history.head().is_some_and(|h| {
        let has = h.state.capabilities(device, &key, h.number, (s.clock)());
        has & need == need
    }))
}

fn secret_text(key: &Identity) -> Zeroizing<String> {
    let bytes = key.secret_bytes();
    let text = std::str::from_utf8(&bytes).expect("a key is text");
    Zeroizing::new(text.to_string())
}

/// The current version of a file, to be unzipped.
pub fn source_of(s: &Session, node: Id) -> Result<Source> {
    let v = s.catalog.nodes.get(&node).and_then(|n| n.current_version());
    let v = v.ok_or_else(|| invalid("This is no file that can be unzipped."))?;
    Ok(Source {
        node: node.hex(),
        version: v.version_id.hex(),
    })
}

impl Looking {
    pub fn new(link: &str, fetcher: &str) -> Result<(Self, wire::LookAtLink)> {
        let url = link.trim();
        let web = |p: &str| {
            url.get(..p.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(p))
        };
        if !(web("https://") || web("http://")) || url.len() > LINK_BYTES {
            return Err(invalid(sealed::why("badLink")));
        }
        let reply = Identity::generate();
        let look = Look {
            url: url.into(),
            stored: None,
            reply: reply.recipient().text(),
        };
        let look = sealed::seal(&look, &Recipient::parse(fetcher)?);
        let ask = wire::LookAtLink {
            look,
            version_id: None,
        };
        Ok((Self { reply, of: None }, ask))
    }

    /// Lends the fetcher a ZIP file of the vault for a look into it. The
    /// person agreed to that.
    pub fn stored(s: &Session, of: &Source, fetcher: &str) -> Result<(Self, wire::LookAtLink)> {
        let reply = Identity::generate();
        let look = Look {
            url: String::new(),
            stored: Some(lend(s, of)?),
            reply: reply.recipient().text(),
        };
        let ask = wire::LookAtLink {
            look: sealed::seal(&look, &Recipient::parse(fetcher)?),
            version_id: Some(of.version.clone()),
        };
        let name = version_at(s, of)?.0.to_string();
        let of = Some((of.clone(), name));
        Ok((Self { reply, of }, ask))
    }

    pub fn open(&self, answer: &[u8]) -> Result<Found> {
        let a: wire::LinkFound = serde_json::from_slice(answer)
            .map_err(|_| ArchiveError::malformed("the answer about the link does not parse"))?;
        let mut found: Found = sealed::open(&a.found, &[&self.reply], SEALED_BYTES)?;
        if let Some(p) = &found.problem {
            return Err(invalid(sealed::why(p)));
        }
        if let Some((of, name)) = &self.of {
            if found.zip.is_none() {
                return Err(invalid(match found.closed.as_deref() {
                    Some("tooMany") => TOO_MANY,
                    _ => "This is no ZIP file that the server can read, or it is damaged.",
                }));
            }
            // What this device knows, and not what the server says.
            (found.source, found.name) = (Some(of.clone()), name.clone());
        }
        Ok(found)
    }
}

/// The folder that holds everything in a ZIP file, when there is one.
fn only_folder(entries: &[Entry]) -> Option<&str> {
    let top = entries.first()?.path.first()?;
    let inside = |e: &Entry| e.path.first() == Some(top) && (e.folder || e.path.len() > 1);
    entries.iter().all(inside).then_some(top)
}

/// The name that a download gets when the person chooses none.
pub fn name_for(found: &Found, unzip: bool) -> String {
    let list = found.zip.as_ref().filter(|_| unzip);
    if let Some(top) = list.and_then(|l| only_folder(&l.entries)) {
        return top.into();
    }
    let ends = found.name.len().checked_sub(4).filter(|i| *i > 0 && unzip);
    match ends.and_then(|i| Some((found.name.get(..i)?, found.name.get(i..)?))) {
        Some((stem, end)) if end.eq_ignore_ascii_case(".zip") => stem.into(),
        _ => found.name.clone(),
    }
}

/// What a client shows before anything starts.
pub fn found_shown(f: &Found) -> Value {
    let zip = f.zip.as_ref().map(|l| {
        let files = || l.entries.iter().filter(|e| !e.folder);
        json!({
            "files": files().count(), "size": files().map(|e| e.size).sum::<u64>(),
            "name": name_for(f, true), "leftOut": l.left_out, "leftOutAll": l.left_out.all(),
            "some": files().take(100).map(|e| json!({ "path": e.path.join("/"), "size": e.size }))
                .collect::<Vec<_>>(),
        })
    });
    let closed = f.closed.as_deref().map(|why| match why {
        "tooMany" => TOO_MANY,
        "noParts" => "The website lets the server look inside only small ZIP files.",
        _ => "The server cannot read what is in it.",
    });
    json!({
        "url": f.url, "site": site(&f.url), "name": f.name, "size": f.size,
        "page": f.page, "zip": zip, "closed": closed,
    })
}

/// The website of a link.
pub fn site(link: &str) -> &str {
    let rest = link.split_once("://").map_or(link, |(_, r)| r);
    rest.split(['/', '?', '#']).next().unwrap_or("")
}

// -- the start -----------------------------------------------------------------------

/// What a look is for.
#[derive(Clone, Debug)]
pub enum Subject {
    Link(String),
    /// A ZIP file of the vault.
    Stored(Source),
}

pub struct Choice {
    pub folder: Id,
    /// Another name than [`name_for`] gives.
    pub name: Option<String>,
    pub unzip: bool,
}

/// Paths of folders, and files with theirs.
type Unpacked<'a> = (Vec<Vec<String>>, Vec<(&'a Entry, Vec<String>)>);

/// The files and folders to make below the new folder, folders first. What the
/// fetcher says is checked again: it is a program of the server.
fn unpacked(entries: &[Entry]) -> Result<Unpacked<'_>> {
    let skip = usize::from(only_folder(entries).is_some());
    let mut folders = BTreeSet::new();
    let mut files = Vec::new();
    let mut taken = HashSet::new();
    for e in entries {
        for part in &e.path {
            names::validate(part.as_bytes())?;
        }
        let path = e.path[skip.min(e.path.len())..].to_vec();
        let above = if e.folder {
            path.len()
        } else {
            path.len().saturating_sub(1)
        };
        folders.extend((1..=above).map(|n| path[..n].to_vec()));
        if !e.folder {
            if path.is_empty() || !taken.insert(path.clone()) {
                return Err(invalid("the list of the ZIP file has a file twice"));
            }
            files.push((e, path));
        }
    }
    if files.iter().any(|(_, p)| folders.contains(p)) {
        return Err(invalid(
            "the list of the ZIP file has a file that is a folder",
        ));
    }
    // Sorted, so that a folder comes before those in it.
    Ok((folders.into_iter().collect(), files))
}

/// The request that starts a download. `replaces` is one that this starts
/// again.
pub fn start(
    s: &Session,
    found: &Found,
    choice: &Choice,
    fetcher: &str,
    replaces: Option<Id>,
) -> Result<wire::StartFetch> {
    destination(s, choice.folder)?;
    let name = match choice.name.as_deref().map(str::trim) {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => name_for(found, choice.unzip),
    };
    names::validate(name.as_bytes())?;
    let list = match (&found.zip, choice.unzip) {
        (Some(l), true) => Some(l),
        (None, true) => return Err(invalid("The server cannot unzip this file.")),
        _ => None,
    };
    let (folders, files) = match list {
        Some(l) => {
            let (folders, files) = unpacked(&l.entries)?;
            if files.is_empty() {
                return Err(invalid("The ZIP file holds no file that can be saved."));
            }
            let files = files
                .into_iter()
                .map(|(e, p)| (e.index, e.size, p))
                .collect();
            (folders, files)
        }
        None => (Vec::new(), vec![(0, found.size, Vec::new())]),
    };
    let stored = match &found.source {
        Some(_) if list.is_none() => return Err(invalid("It is in the vault already.")),
        Some(of) => Some(lend(s, of)?),
        None => None,
    };
    let segment = SEGMENT_BYTES as u64;
    let (mut order, mut record, mut bounds) = (Vec::new(), Vec::new(), Vec::new());
    for (index, size, path) in files {
        let key = Identity::generate();
        order.push(OrderFile {
            index,
            size,
            recipient: key.recipient().text(),
        });
        record.push(RecordFile {
            path,
            size,
            version: Id::random().hex(),
            key: secret_text(&key),
        });
        let left = |i: u64| (size - i * segment).min(segment);
        let all = (0..size.div_ceil(segment)).map(|i| segment_object_bound(left(i)));
        bounds.push(all.collect());
    }
    let order = Order {
        url: found.url.clone(),
        stored,
        size: found.size,
        mark: found.mark.clone(),
        unzip: list.map(|l| l.count),
        segment_bytes: segment,
        window_bytes: s.window_bytes,
        files: order,
    };
    let fetch = Id::random();
    let consent = found.source.as_ref().map(|of| agree(s, of, fetch));
    let record = Record {
        url: found.url.clone(),
        source: found.source.clone(),
        consent: consent.transpose()?,
        epoch: s.state.access_epoch,
        folder: choice.folder.hex(),
        name,
        unzip: choice.unzip,
        folders,
        files: record,
        left_out: list.map(|l| l.left_out).unwrap_or_default(),
    };
    Ok(wire::StartFetch {
        fetch_id: fetch.hex(),
        replaces: replaces.map(|r| r.hex()),
        version_id: found.source.as_ref().map(|of| of.version.clone()),
        order: sealed::seal(&order, &Recipient::parse(fetcher)?),
        record: sealed::seal(&record, &s.keys.scope_access.recipient()),
        files: bounds,
        targets: drive_client::placement::of(s, choice.folder).0,
    })
}

// -- what goes on ----------------------------------------------------------------------

/// A download with what this device knows of it.
pub struct Fetching {
    pub id: Id,
    pub info: wire::FetchInfo,
    /// Nothing when no key of this device opens it.
    pub record: Option<Record>,
}

/// What a device does next for a download, without asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    Nothing,
    /// Its files have arrived: sign them.
    Finish,
    /// The fetcher lost it, or its keys are of an earlier access epoch.
    Again,
}

impl Fetching {
    pub fn open(s: &Session, info: wire::FetchInfo) -> Result<Self> {
        Ok(Self {
            id: Id::parse_hex(&info.fetch_id)?,
            record: sealed::open(&info.record, &s.scope_identities(), SEALED_BYTES).ok(),
            info,
        })
    }

    pub fn due(&self, s: &Session) -> Due {
        let Some(r) = &self.record else {
            return Due::Nothing;
        };
        if self.info.taken || !has_caps(s, caps::CONTRIBUTE) {
            return Due::Nothing;
        }
        match self.info.state.as_str() {
            "lost" => Due::Again,
            "fetched" if r.epoch != s.state.access_epoch => Due::Again,
            "fetched" => Due::Finish,
            _ => Due::Nothing,
        }
    }

    /// The row of the transfer panel.
    pub fn shown(&self) -> Value {
        let i = &self.info;
        let r = self.record.as_ref();
        let failed = i.state == "failed";
        let link = r.filter(|r| r.source.is_none());
        json!({
            "id": i.fetch_id,
            "name": r.map(|r| r.name.clone()),
            "url": link.map(|r| r.url.clone()),
            "site": link.map(|r| site(&r.url).to_string()),
            // It unzips a ZIP file of the vault.
            "stored": r.is_some_and(|r| r.source.is_some()),
            "folder": r.map(|r| r.folder.clone()),
            "unzip": r.is_some_and(|r| r.unzip),
            "files": r.map_or(1, |r| r.files.len()),
            "leftOut": r.map_or(0, |r| r.left_out.all()),
            "size": r.map_or(0, |r| r.files.iter().map(|f| f.size).sum::<u64>()),
            "bytes": i.bytes,
            "state": if i.taken && i.state == "fetched" { "saving" } else { i.state.as_str() },
            "code": failed.then(|| i.reason.clone()),
            "reason": failed.then(|| sealed::why(i.reason.as_deref().unwrap_or(""))),
            "at": i.created_at,
        })
    }

    /// What the person who started it chose, for another start: a link or a
    /// ZIP file of the vault, and the rest.
    pub fn choice(&self, s: &Session) -> Result<(Subject, Choice)> {
        let r = self
            .record
            .as_ref()
            .ok_or_else(|| ArchiveError::wrong_key("no key of this device opens this download"))?;
        let folder = folder_of(s, &r.folder)?;
        Ok((
            match &r.source {
                // The service could have made this record, to get a key.
                Some(of) => match &r.consent {
                    Some(c) if agreed(s, of, c, self.id)? => Subject::Stored(of.clone()),
                    _ => {
                        return Err(invalid(
                            "This device cannot tell that somebody allowed the server to read \
                             the ZIP file. Unzip it again.",
                        ))
                    }
                },
                None => Subject::Link(r.url.clone()),
            },
            Choice {
                folder: folder.0,
                name: Some(r.name.clone()),
                unzip: r.unzip,
            },
        ))
    }
}

/// The chosen folder, or the top of the vault when it is gone.
fn folder_of(s: &Session, folder: &str) -> Result<(Id, bool)> {
    match Id::parse_hex(folder) {
        Ok(id) if destination(s, id).is_ok() => Ok((id, false)),
        _ => Ok((s.resolve("/")?, true)),
    }
}

/// The first file of a download in the vault, when a device has saved it.
pub fn saved(r: &Record, s: &Session) -> Option<Id> {
    let version = Id::parse_hex(&r.files.first()?.version).ok()?;
    let mut nodes = s.catalog.nodes.values();
    nodes
        .find(|n| n.versions.iter().any(|v| v.version_id == version))
        .map(|n| n.id)
}

/// A download that this device puts into the vault, step by step.
pub struct Finishing {
    fetch: Id,
    lease: Id,
    renewed: f64,
    record: Record,
    sessions: Vec<wire::TakenSession>,
    staged: Vec<StagedVersion>,
    /// Files whose previews are still to be asked for, once it is saved.
    asks: Option<usize>,
    /// The name that it got, and whether its folder was gone.
    name: String,
    moved: bool,
    node: Option<Id>,
}

pub enum Step {
    More,
    /// The files are in the vault.
    Done(Value),
    /// It cannot be finished with these keys or sessions: it starts again.
    Again,
}

impl Finishing {
    fn saved(&self, s: &Session) -> Option<Id> {
        saved(&self.record, s)
    }

    /// The operations that put the files into the vault, all in one revision.
    fn operations(&mut self, s: &Session) -> Result<Vec<Operation>> {
        let r = &self.record;
        let (folder, moved) = folder_of(s, &r.folder)?;
        let taken: HashSet<String> = siblings(s, folder).into_iter().map(|c| c.0).collect();
        let name = match taken.contains(&names::collision_key(&r.name)) {
            true => numbered(&r.name, &taken),
            false => r.name.clone(),
        };
        names::validate(name.as_bytes())?;
        let now = i64::try_from((s.clock)())
            .unwrap_or(0)
            .saturating_mul(1_000_000_000);
        let make = |parent: Id, name: &str, ops: &mut Vec<Operation>| {
            let id = Id::random();
            let mut op = Operation::new(OpKind::CreateFolder, id);
            op.parent_id = Some(parent);
            op.name = Some(name.as_bytes().to_vec());
            op.mtime_ns = Some(now);
            ops.push(op);
            id
        };
        let mut ops = Vec::new();
        let mut at: HashMap<&[String], Id> = HashMap::new();
        if r.unzip {
            at.insert(&[], make(folder, &name, &mut ops));
        }
        let missing = || invalid("a file of this download has no folder");
        for path in &r.folders {
            let (last, above) = path.split_last().ok_or_else(missing)?;
            let parent = *at.get(above).ok_or_else(missing)?;
            names::validate(last.as_bytes())?;
            at.insert(path, make(parent, last, &mut ops));
        }
        for (f, v) in r.files.iter().zip(&self.staged) {
            let (parent, name) = match f.path.split_last() {
                None => (folder, &name),
                Some((last, above)) => (*at.get(above).ok_or_else(missing)?, last),
            };
            names::validate(name.as_bytes())?;
            let mut op = Operation::new(OpKind::CreateFile, Id::random());
            op.parent_id = Some(parent);
            op.name = Some(name.as_bytes().to_vec());
            op.version_id = Some(v.version_id);
            op.manifest_digest = Some(v.manifest_digest);
            ops.push(op);
        }
        self.node = ops.first().map(|o| o.node_id);
        self.name = name;
        self.moved = moved;
        Ok(ops)
    }
}

impl RemoteStore {
    pub fn fetcher_path(vault: Id) -> String {
        Self::path(&format!("/vaults/{vault}/fetcher"))
    }

    pub fn looks_path(vault: Id) -> String {
        Self::path(&format!("/vaults/{vault}/fetcher/looks"))
    }

    pub fn fetches_path(vault: Id) -> String {
        Self::path(&format!("/vaults/{vault}/fetches"))
    }

    pub fn fetch_path(vault: Id, fetch: Id) -> String {
        format!("{}/{fetch}", Self::fetches_path(vault))
    }

    /// The key of the fetcher, or nothing where the server has none.
    pub fn fetcher(&self, vault: Id) -> Result<Option<wire::FetcherInfo>> {
        let ask = || self.send("GET", &Self::fetcher_path(vault), &[]);
        match self.retrying(ask) {
            Ok(f) => Ok(Some(f)),
            // An older server knows no such address.
            Err(Failure::Problem(p)) if p.status == 404 => Ok(None),
            Err(e) => Err(told(e)),
        }
    }

    fn fetcher_key(&self, vault: Id) -> Result<String> {
        self.fetcher(vault)?
            .map(|f| f.public_key)
            .ok_or_else(|| invalid(why("noFetcher").expect("known")))
    }

    /// Does something with the key of the fetcher, and once more when the
    /// fetcher started anew and has another.
    fn with_fetcher<T>(&self, vault: Id, f: impl Fn(&str) -> Result<Std<T, Failure>>) -> Result<T> {
        for last in [false, true] {
            match f(&self.fetcher_key(vault)?)? {
                Err(e) if e.code() == Some("fetcherRestarted") && !last => {}
                other => return other.map_err(told),
            }
        }
        unreachable!("the second attempt returns")
    }

    /// Asks the server what is at a link.
    pub fn look_at(&self, vault: Id, link: &str) -> Result<Found> {
        self.look(vault, |key| Looking::new(link, key))
    }

    /// Lets the server look into a ZIP file of the vault.
    pub fn look_into(&self, s: &Session, of: &Source) -> Result<Found> {
        self.look(s.state.vault(), |key| Looking::stored(s, of, key))
    }

    fn look(
        &self,
        vault: Id,
        make: impl Fn(&str) -> Result<(Looking, wire::LookAtLink)>,
    ) -> Result<Found> {
        let (looking, answer) = self.with_fetcher(vault, |key| {
            let (looking, ask) = make(key)?;
            let body = serde_json::to_vec(&ask).expect("a request serializes");
            let answer = self.exchange("POST", &Self::looks_path(vault), &body, JSON_LIMIT);
            Ok(answer.map(|a| (looking, a)))
        })?;
        looking.open(&answer)
    }

    pub fn start_fetch(
        &self,
        s: &Session,
        found: &Found,
        choice: &Choice,
        replaces: Option<Id>,
    ) -> Result<wire::FetchInfo> {
        let vault = s.state.vault();
        self.with_fetcher(vault, |key| {
            let ask = start(s, found, choice, key, replaces)?;
            Ok(self.retrying(|| self.json("POST", &Self::fetches_path(vault), &ask)))
        })
    }

    /// Looks at what a download was for again and starts it anew.
    pub fn fetch_again(&self, s: &Session, f: &Fetching) -> Result<wire::FetchInfo> {
        let (of, choice) = f.choice(s)?;
        let found = match &of {
            Subject::Link(link) => self.look_at(s.state.vault(), link)?,
            Subject::Stored(of) => self.look_into(s, of)?,
        };
        self.start_fetch(s, &found, &choice, Some(f.id))
    }

    /// The downloads of the vault. An older server has none.
    pub fn fetches(&self, s: &Session) -> Result<Vec<Fetching>> {
        let path = Self::fetches_path(s.state.vault());
        match self.retrying(|| self.exchange("GET", &path, &[], JSON_LIMIT)) {
            Ok(answer) => fetches_open(s, &answer),
            Err(Failure::Problem(p)) if p.status == 404 => Ok(Vec::new()),
            Err(e) => Err(told(e)),
        }
    }

    /// Cancels a download, or takes one that ended off the list.
    pub fn end_fetch(&self, vault: Id, fetch: Id) -> Result<()> {
        self.close_fetch(vault, fetch, "").map_err(told)
    }

    fn close_fetch(&self, vault: Id, fetch: Id, lease: &str) -> Std<(), Failure> {
        let path = format!("{}{lease}", Self::fetch_path(vault, fetch));
        match self.retrying(|| self.exchange("DELETE", &path, &[], JSON_LIMIT)) {
            // Somebody else ended it, or the answer to the first try was lost.
            Err(Failure::Problem(p)) if p.status == 404 => Ok(()),
            other => other.map(|_| ()),
        }
    }

    fn take_fetch(&self, vault: Id, fetch: Id, lease: Id) -> Std<wire::TakenFetch, Failure> {
        let path = format!("{}/take", Self::fetch_path(vault, fetch));
        let ask = wire::TakeFetch { lease: lease.hex() };
        self.retrying(|| self.json("POST", &path, &ask))
    }

    /// Takes a download whose files have arrived. Nothing when another device
    /// was quicker.
    pub fn finish_fetch(&self, s: &Session, f: &Fetching) -> Result<Option<Finishing>> {
        let Some(record) = f.record.clone() else {
            return Ok(None);
        };
        let lease = Id::random();
        let taken = match self.take_fetch(s.state.vault(), f.id, lease) {
            Ok(t) => t,
            Err(e) if matches!(e.code(), Some("fetchTaken" | "notFound")) => return Ok(None),
            Err(e) => return Err(told(e)),
        };
        if taken.sessions.len() != record.files.len() {
            return Err(invalid("the download has another number of files"));
        }
        Ok(Some(Finishing {
            fetch: f.id,
            lease,
            renewed: self.http.now(),
            name: record.name.clone(),
            record,
            sessions: taken.sessions,
            staged: Vec::new(),
            asks: None,
            moved: false,
            node: None,
        }))
    }

    /// Signs the manifest of one file from what the fetcher found out.
    fn sign_fetched(&self, s: &Session, f: &Finishing, n: usize) -> Result<StagedVersion> {
        let file = &f.record.files[n];
        let key = Identity::parse(&file.key)?;
        let path = format!("{}/files/{n}", Self::fetch_path(s.state.vault(), f.fetch));
        let sealed = self
            .retrying(|| self.exchange("GET", &path, &[], FACTS_BYTES))
            .map_err(told)?;
        let facts: Facts = sealed::open(&sealed, &[&key], FACTS_BYTES)?;
        if facts.size != file.size {
            return Err(invalid("the file has another size than the website said"));
        }
        let mut segments = Vec::with_capacity(facts.segments.len());
        let mut secrets = Vec::with_capacity(facts.segments.len());
        for part in &facts.segments {
            let (r, secret) = part.parts()?;
            segments.push(r);
            secrets.push(secret);
        }
        let hashes = SourceHashes {
            size: facts.size,
            file_digest: Digest::parse_hex(&facts.digest)?,
            window_hashes: facts.windows,
        };
        let name = file.path.last().unwrap_or(&f.record.name);
        let version = Id::parse_hex(&file.version)?;
        let (bytes, digest) = s.build_manifest(
            &key,
            version,
            segments,
            secrets,
            hashes,
            facts.mtime_ns,
            name,
        )?;
        // As every reader checks it, before it is stored for good.
        Manifest::open(&bytes)?.manifest.open_secret(&key)?;
        self.put_manifest(Id::parse_hex(&f.sessions[n].session_id)?, &bytes)?;
        Ok(StagedVersion {
            version_id: version,
            manifest_digest: digest,
            keys: s.key_mark(),
        })
    }

    /// Goes on with a download, for at most so many files. After an error the
    /// same step can be tried again.
    pub fn finish_step(&self, s: &mut Session, f: &mut Finishing, most: usize) -> Result<Step> {
        let vault = s.state.vault();
        if let Some(from) = f.asks {
            let to = (from + most).min(f.record.files.len());
            for n in from..to {
                self.ask_for_derivatives(s, &f.record.files[n], &f.record.name)?;
                f.asks = Some(n + 1);
            }
            if to < f.record.files.len() {
                return Ok(Step::More);
            }
            return Ok(Step::Done(json!({
                "id": f.fetch.hex(), "name": f.name, "node": f.node.map(|n| n.hex()),
                "folder": f.node.and_then(|n| s.catalog.nodes.get(&n)).map(|n| n.parent.hex()),
                "files": f.record.files.len(), "unzip": f.record.unzip,
                "leftOut": f.record.left_out.all(), "moved": f.moved,
            })));
        }
        if self.http.now() - f.renewed > 30. {
            match self.take_fetch(vault, f.fetch, f.lease) {
                Ok(_) => f.renewed = self.http.now(),
                Err(e) => return Err(told(e)),
            }
        }
        if f.staged.is_empty() {
            s.refresh()?;
            if let Some(node) = f.saved(s) {
                return self.close_saved(s, f, Some(node));
            }
            if f.record.epoch != s.state.access_epoch
                || f.sessions.iter().any(|x| x.state != "open")
            {
                return Ok(Step::Again);
            }
        }
        if f.staged.len() < f.record.files.len() {
            let to = (f.staged.len() + most).min(f.record.files.len());
            for n in f.staged.len()..to {
                let one = self.sign_fetched(s, f, n)?;
                f.staged.push(one);
            }
            return Ok(Step::More);
        }
        // An earlier try may have saved it without hearing of it.
        s.refresh()?;
        if let Some(node) = f.saved(s) {
            return self.close_saved(s, f, Some(node));
        }
        let staged = f.staged.clone();
        match commit_all(s, &staged, |s| f.operations(s)) {
            Ok(_) => self.close_saved(s, f, None),
            // The keys changed while it was signed: once more, or from the start.
            Err(e) if e.message.contains("staleKeys") => {
                s.refresh()?;
                f.staged.clear();
                Ok(Step::More)
            }
            Err(e) if is_pending(&e) => {
                self.http.sleep(std::time::Duration::from_millis(500));
                Ok(Step::More)
            }
            Err(e) => Err(e),
        }
    }

    fn close_saved(&self, s: &Session, f: &mut Finishing, node: Option<Id>) -> Result<Step> {
        self.close_fetch(s.state.vault(), f.fetch, &format!("?lease={}", f.lease))
            .map_err(told)?;
        if node.is_some() && !f.record.unzip {
            f.node = node;
        }
        f.asks = Some(0);
        Ok(Step::More)
    }

    /// The previews and the search text, as after an upload. No device has
    /// the file, so the one that finds the request makes them.
    fn ask_for_derivatives(&self, s: &Session, f: &RecordFile, name: &str) -> Result<()> {
        let name = f.path.last().map_or(name, String::as_str).as_bytes();
        let version = Id::parse_hex(&f.version)?;
        let all = s.catalog.nodes.values().flat_map(|n| &n.versions);
        let Some(v) = all.into_iter().find(|v| v.version_id == version) else {
            return Ok(());
        };
        let text = extract_for(name).map(|_| CONTENT_INDEX);
        let beside = beside_previews(name, "").iter().copied();
        for r in recipe_for(name, "").into_iter().chain(beside).chain(text) {
            self.request_derivatives(s, v, r)?;
        }
        Ok(())
    }
}

/// Opens the answer to a request for [`RemoteStore::fetches_path`].
pub fn fetches_open(s: &Session, answer: &[u8]) -> Result<Vec<Fetching>> {
    let list: wire::Fetches = serde_json::from_slice(answer)
        .map_err(|_| ArchiveError::malformed("the list of downloads does not parse"))?;
    list.fetches
        .into_iter()
        .map(|i| Fetching::open(s, i))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, folder: bool) -> Entry {
        Entry {
            path: path.split('/').map(Into::into).collect(),
            folder,
            ..Entry::default()
        }
    }

    fn found(name: &str, entries: &[(&str, bool)]) -> Found {
        Found {
            name: name.into(),
            zip: Some(sealed::Listing {
                entries: entries.iter().map(|(p, f)| entry(p, *f)).collect(),
                ..Default::default()
            }),
            ..Found::default()
        }
    }

    #[test]
    fn the_one_folder_in_an_archive_is_the_new_folder() {
        let one = found(
            "x-1.0.zip",
            &[("x", true), ("x/a", false), ("x/b/c", false)],
        );
        assert_eq!(
            (name_for(&one, true), name_for(&one, false)),
            ("x".into(), "x-1.0.zip".into())
        );
        let list = one.zip.unwrap();
        let (folders, files) = unpacked(&list.entries).unwrap();
        assert_eq!(folders, [["b"]]);
        let paths: Vec<_> = files.iter().map(|f| f.1.join("/")).collect();
        assert_eq!(paths, ["a", "b/c"]);

        let more = found("Photos.ZIP", &[("a/1", false), ("b/2", false)]);
        assert_eq!(name_for(&more, true), "Photos");
        let single = found("one.zip", &[("readme.txt", false)]);
        assert_eq!(name_for(&single, true), "one");
        assert_eq!(
            unpacked(&single.zip.unwrap().entries).unwrap().1[0].1,
            ["readme.txt"]
        );
    }

    #[test]
    fn a_list_that_leads_elsewhere_is_refused_by_the_client_too() {
        for bad in [
            &[("a/../b", false)][..],
            &[("a", false), ("a", false), ("b", false)],
            &[("a", false), ("a/b", false), ("c", false)],
        ] {
            let f = found("x.zip", bad);
            assert!(unpacked(&f.zip.unwrap().entries).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_website_of_a_link() {
        assert_eq!(site("https://example.org/a/b?c"), "example.org");
        assert_eq!(site("http://example.org:8080"), "example.org:8080");
    }
}
