//! What a device keeps between two unlocks: it saves the work and the
//! requests of the second one, and it is never believed about anything that
//! the store or the device state says otherwise.

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use common::{clock, file, folder};
use drive_archive::archive::Archive;
use drive_archive::model::{OpKind, Operation};
use drive_archive::source::{Mark, Source};
use drive_archive::{layout, Digest, Id};
use drive_client::cache::{Cache, Write};
use drive_client::store::since;
use drive_client::*;

type Records = Vec<(String, Arc<Vec<u8>>)>;

/// A store that, as the service does, gives the records in order and can go
/// on from those that a device has.
#[derive(Clone)]
struct Remote {
    /// The storage behind it.
    records: Arc<Mutex<Records>>,
    objects: MemoryStore,
    /// What this client read, and a name for it.
    read: Arc<Mutex<(Id, Records)>>,
    asked: Arc<AtomicUsize>,
}

struct Read(Id, Vec<String>, HashMap<String, Arc<Vec<u8>>>, MemoryStore);

impl Read {
    fn new((of, records): &(Id, Records), objects: &MemoryStore) -> Self {
        let keys = records.iter().map(|r| r.0.clone()).collect();
        Self(
            *of,
            keys,
            records.iter().cloned().collect(),
            objects.clone(),
        )
    }
}

impl Remote {
    fn new() -> Self {
        Self {
            records: Arc::default(),
            objects: MemoryStore::new("objects"),
            read: Arc::new(Mutex::new((Id::random(), Vec::new()))),
            asked: Arc::default(),
        }
    }

    /// Another client of the same storage.
    fn client(&self) -> Self {
        Self {
            records: self.records.clone(),
            objects: self.objects.clone(),
            ..Self::new()
        }
    }

    /// The storage as it was after its first `n` records.
    fn until(&self, n: usize) -> Self {
        let records = self.records.lock().unwrap()[..n].to_vec();
        Self {
            records: Arc::new(Mutex::new(records)),
            ..self.client()
        }
    }
}

impl Source for Read {
    fn name(&self) -> &str {
        "read"
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        Ok(self
            .1
            .iter()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect())
    }
    fn get(&self, key: &str, limit: usize) -> Result<Option<Vec<u8>>> {
        if key.starts_with(layout::OBJECTS_PREFIX) {
            return self.3.source()?.get(key, limit);
        }
        Ok(self.2.get(key).map(|b| b.to_vec()))
    }
    fn added(&self, mark: Option<Mark>) -> Option<(Vec<String>, Mark)> {
        since(self.0, &self.1, mark)
    }
}

impl Store for Remote {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<()> {
        if key.starts_with(layout::OBJECTS_PREFIX) {
            return self.objects.put(key, bytes);
        }
        let record = (key.to_string(), Arc::new(bytes.to_vec()));
        self.records.lock().unwrap().push(record);
        Ok(())
    }
    fn begin_version<'a>(&'a self, v: Id, _: &[u64]) -> Result<Box<dyn VersionUpload + 'a>> {
        Ok(Box::new(DirectUpload::new(self, v)))
    }
    fn put_envelopes(&self, v: Id, e: &[GrantEnvelope]) -> Result<()> {
        self.objects.put_envelopes(v, e)
    }
    fn envelopes(&self, v: Id) -> Result<Vec<GrantEnvelope>> {
        self.objects.envelopes(v)
    }
    fn source(&self) -> Result<Box<dyn Source>> {
        let all = self.records.lock().unwrap();
        let mut read = self.read.lock().unwrap();
        // The last known record has to be there still.
        let same =
            all.len() >= read.1.len() && read.1.last().is_none_or(|l| all[read.1.len() - 1] == *l);
        if !same {
            *read = (Id::random(), Vec::new());
        }
        let from = read.1.len();
        self.asked.fetch_add(all.len() - from, Ordering::SeqCst);
        read.1.extend_from_slice(&all[from..]);
        Ok(Box::new(Read::new(&read, &self.objects)))
    }
    fn resume(
        &self,
        records: Records,
        _: &Archive,
        _: (u64, Digest),
    ) -> Option<(Box<dyn Source>, Mark)> {
        let mut read = self.read.lock().unwrap();
        *read = (Id::random(), records);
        let source = Read::new(&read, &self.objects);
        let mark = source.added(None)?.1;
        Some((Box::new(source), mark))
    }
    fn kind(&self) -> &str {
        "memory"
    }
    fn location(&self) -> String {
        "memory".into()
    }
}

fn unlock(remote: &Remote, state: &state::DeviceState, kept: &[u8]) -> Option<Result<Session>> {
    let store: Arc<dyn Store> = Arc::new(remote.clone());
    let o = Cache::open(kept, store.clone(), state.clone(), clock)?;
    assert!(o.length <= kept.len());
    let state = o.session.state.clone();
    Some(
        store
            .source()
            .and_then(|source| Session::open_on(store, source, state, clock, Some(&o.session))),
    )
}

/// Applies a write as a platform does.
fn keep(cache: &mut Cache, s: &Session, kept: &mut Vec<u8>) {
    match cache.write(s) {
        Write::Nothing => {}
        Write::Whole(b) => *kept = b,
        Write::More(b) => kept.extend_from_slice(&b),
    }
}

fn same(a: &Session, b: &Session) {
    assert_eq!(a.head(), b.head());
    assert_eq!(a.catalog.image(), b.catalog.image());
    assert_eq!(
        format!("{:?}", a.catalog.nodes),
        format!("{:?}", b.catalog.nodes)
    );
    assert_eq!(a.archive.revisions.len(), b.archive.revisions.len());
    assert_eq!(a.archive.manifests.len(), b.archive.manifests.len());
    assert_eq!(a.recovery, b.recovery);
}

#[test]
fn a_kept_vault_saves_the_reading_and_nothing_of_the_checking() {
    let remote = Remote::new();
    let made = create_vault(&remote, "device", clock).unwrap();
    let mut s = Session::open(Arc::new(remote.clone()), made.state, clock).unwrap();
    let root = s.state.root();
    let a = folder(&mut s, root, "secret name");
    file(&mut s, a, "a.txt", b"a");
    // A replaced version: the limit for earlier versions counts from the
    // revision that replaced it, so a kept vault has to know that too.
    let d = file(&mut s, a, "d.txt", b"one");
    let two = s.stage_bytes(b"two", 2, "d.txt").unwrap();
    let mut op = Operation::new(OpKind::AddVersion, d);
    op.version_id = Some(two.version_id);
    op.manifest_digest = Some(two.manifest_digest);
    let at = s.commit(vec![op], &[two]).unwrap();
    assert_eq!(s.catalog.nodes[&d].versions[0].replaced, Some(at));
    let mut cache = Cache::new(&s.state).unwrap();
    let mut kept = Vec::new();
    keep(&mut cache, &s, &mut kept);
    let (first, old_state) = (kept.clone(), s.state.clone());
    // Later changes go to the end; the same session again writes nothing.
    let f = file(&mut s, a, "b.txt", b"b");
    s.trash("/secret name/a.txt").unwrap();
    keep(&mut cache, &s, &mut kept);
    assert!(kept.starts_with(&first) && kept.len() > first.len());
    assert!(matches!(cache.write(&s), Write::Nothing));
    assert!(!kept.windows(11).any(|w| w == b"secret name"));

    let client = remote.client();
    let again = unlock(&client, &s.state, &kept).unwrap().unwrap();
    same(&again, &s);
    assert_eq!(client.asked.load(Ordering::SeqCst), 0);
    // What another device changed meanwhile, and a content that is read.
    s.rename("/secret name/b.txt", "c.txt").unwrap();
    let mut again = unlock(&client, &again.state, &kept).unwrap().unwrap();
    same(&again, &s);
    assert_eq!(client.asked.load(Ordering::SeqCst), 1);
    let v = again.catalog.nodes[&f].current_version().unwrap();
    assert_eq!(again.read_version(v).unwrap(), b"b");
    again.mkdir("/more").unwrap();
    s.reload().unwrap();
    same(&again, &s);

    // One that ends before the last verified head is of no use, also when
    // only its end was cut off.
    let state = again.state.clone();
    assert!(unlock(&client, &state, &kept).is_none());
    assert!(unlock(&client, &old_state, &first).unwrap().is_ok());
    keep(&mut cache, &s, &mut kept);
    assert!(unlock(&client, &state, &kept).unwrap().is_ok());
    assert!(unlock(&client, &state, &kept[..kept.len() - 1]).is_none());
    // What a crash left behind the end does not count.
    let mut cut = kept.clone();
    cut.extend_from_slice(&first[25..90]);
    let o = Cache::open(&cut, Arc::new(remote.client()), state.clone(), clock).unwrap();
    assert_eq!(o.length, kept.len());

    // A changed byte, frames in another order, and the cache of another
    // device are found.
    for at in (0..kept.len()).step_by(61) {
        let mut bad = kept.clone();
        bad[at] ^= 1;
        assert!(unlock(&client, &state, &bad).is_none(), "byte {at}");
    }
    let frame =
        |at: usize| at + 28 + u32::from_be_bytes(kept[at..at + 4].try_into().unwrap()) as usize;
    let (one, two) = (frame(25), frame(frame(25)));
    let swapped = [&kept[..25], &kept[one..two], &kept[25..one], &kept[two..]].concat();
    assert!(unlock(&client, &state, &swapped).is_none());
    let mut other = state.clone();
    other.device_seed = hex::encode([7; 32]).into();
    assert!(unlock(&client, &other, &kept).is_none());

    // A store that lost the end of the history is told as without a cache.
    let n = remote.records.lock().unwrap().len();
    for lost in 1..4 {
        let e = unlock(&remote.until(n - lost), &state, &kept).unwrap();
        let Err(e) = e else {
            panic!("a rollback was taken for the present state")
        };
        assert!(e.message.contains("security warning"), "{e}");
    }
}

/// With one revision for each file, 10,000 here. The first unlock verifies
/// and decrypts all of them.
#[test]
fn a_second_unlock_takes_a_tenth_of_the_first() {
    const N: usize = 10_000;
    let remote = Remote::new();
    let made = create_vault(&remote, "device", clock).unwrap();
    let mut s = Session::open(Arc::new(remote.clone()), made.state, clock).unwrap();
    // The changes come from a store that does not copy its records each time.
    let fast = common::Shared::new();
    for (k, b) in remote.records.lock().unwrap().iter() {
        fast.put(k, b).unwrap();
    }
    s = common::open(&fast, s.state.clone());
    let root = s.state.root();
    for i in 0..N {
        file(&mut s, root, &format!("file {i}.txt"), b"x");
    }
    let mut all: Records = Vec::new();
    for (k, b) in fast.memory.objects() {
        if !k.starts_with(layout::OBJECTS_PREFIX) {
            all.push((k, Arc::new(b)));
        }
    }
    *remote.records.lock().unwrap() = all;
    let client = remote.client();
    let t = Instant::now();
    let first = Session::open(Arc::new(client), s.state.clone(), clock).unwrap();
    let one = t.elapsed();
    let mut kept = Vec::new();
    let t = Instant::now();
    keep(&mut Cache::new(&s.state).unwrap(), &first, &mut kept);
    let writing = t.elapsed();
    let client = remote.client();
    let t = Instant::now();
    let second = unlock(&client, &s.state, &kept).unwrap().unwrap();
    let two = t.elapsed();
    println!("{N} revisions: first unlock {one:?}, second {two:?}; the cache has {} bytes, written in {writing:?}", kept.len());
    same(&first, &second);
    assert_eq!(client.asked.load(Ordering::SeqCst), 0);
    // Without optimization the time is that of this workspace's own code, and
    // the signatures and decryption that the cache saves are optimized.
    if !cfg!(debug_assertions) {
        assert!(two * 10 < one, "{one:?} and {two:?}");
    }
}
