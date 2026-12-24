//! The storage adapter: the only operations of the service on a storage
//! target. Nothing overwrites a published object, and objects carry no
//! user metadata, tags or meaningful content types.

use std::fs;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use drive_archive::Digest;
use futures::TryStreamExt;
use object_store::aws::AmazonS3Builder;
use object_store::path::Path as ObjectPath;
use object_store::{
    GetOptions, GetRange, ObjectStore, ObjectStoreExt, PutMode, PutOptions, PutPayload, RetryError,
};

use crate::config::{Secret, Target};
use crate::metrics::Traffic;

/// What a storage operation failed with.
#[derive(Debug)]
pub enum StorageError {
    /// Another object is at the key.
    Conflict(String),
    /// The range is outside the object.
    InvalidRange,
    /// The target answers, but its medium cannot give the bytes back.
    Damaged(String),
    /// The target failed or could not be reached; the outcome of a write is
    /// unknown.
    Failed(String),
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StorageError::Conflict(m) | StorageError::Damaged(m) | StorageError::Failed(m) => {
                f.write_str(m)
            }
            StorageError::InvalidRange => f.write_str("the range is outside the object"),
        }
    }
}

pub type StorageResult<T> = Result<T, StorageError>;

/// The result of a write of a new object.
#[derive(Debug, PartialEq, Eq)]
pub enum Written {
    /// The adapter wrote the object.
    Created,
    /// The same bytes were already there.
    Existing,
}

/// The facts that a target gives about one object.
#[derive(Clone, Debug)]
pub struct ObjectStat {
    pub length: u64,
    /// The provider version, where the target has versions.
    pub version: Option<String>,
}

/// The disk of a target, as the service can use it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    pub total: u64,
    pub free: u64,
}

#[async_trait]
pub trait StorageAdapter: Send + Sync {
    /// The immutable identifier of the target.
    fn target_id(&self) -> &str;
    /// The kind for the root hint of a vault: `server-local` or `s3`.
    fn kind(&self) -> &str;
    /// Where the recovery root is, for the root hint and the kit.
    fn location(&self) -> String;
    /// The hint for a kit and a storage root of the catalog: everything that
    /// a reader without the service needs, except credentials.
    fn hint(&self) -> String;
    /// Writes an object under a new key. The same bytes at the key are a
    /// success; other bytes are a conflict.
    async fn write_new(&self, key: &str, bytes: Bytes) -> StorageResult<Written>;
    async fn stat(&self, key: &str) -> StorageResult<Option<ObjectStat>>;
    /// Reads a byte range of an object, of an exact version where the
    /// target has versions.
    async fn range_read(
        &self,
        key: &str,
        range: Range<u64>,
        version: Option<&str>,
    ) -> StorageResult<Bytes>;
    /// Reads a whole object of at most `limit` bytes, for read back.
    async fn read(&self, key: &str, limit: u64) -> StorageResult<Option<Bytes>>;
    /// Lists the keys below a prefix, one page after `after`.
    async fn list_for_recovery(
        &self,
        prefix: &str,
        after: Option<&str>,
        page: usize,
    ) -> StorageResult<Vec<String>>;
    /// Deletes one object at one locator and version, only for an executed
    /// deletion plan.
    async fn delete_exact_replica(&self, key: &str, version: Option<&str>) -> StorageResult<()>;
    /// Puts the right bytes in the place of an object that a check found
    /// damaged, in one step. The caller compared them with the digest.
    async fn replace_damaged(&self, key: &str, bytes: Bytes) -> StorageResult<()>;
    /// Whether the target answers and is the one that it should be.
    async fn probe(&self) -> StorageResult<()>;
    /// The whole and the free bytes of the disk, where the target has one.
    async fn space(&self) -> StorageResult<Option<Space>> {
        Ok(None)
    }
    /// How many operations failed because the provider asked to slow down.
    fn throttled(&self) -> u64 {
        0
    }
    /// Removes what writes left that a stop cut short more than a day ago,
    /// and returns how many there were.
    async fn sweep(&self) -> StorageResult<usize> {
        Ok(0)
    }
}

/// Reads an object back and checks its length and digest.
pub async fn verify_read_back(
    adapter: &dyn StorageAdapter,
    key: &str,
    length: u64,
    digest: &Digest,
) -> StorageResult<bool> {
    match adapter.read(key, length).await {
        Ok(Some(b)) => Ok(b.len() as u64 == length && Digest::of(&b) == *digest),
        Ok(None) => Ok(false),
        // A larger object fails the limit and is not the expected object.
        Err(StorageError::Conflict(_) | StorageError::Damaged(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Opens a target. Nothing is read or made there yet.
pub fn open(target: &Target) -> Result<Marked, String> {
    match target {
        // One small read before each write: a disk goes away at any time.
        Target::ServerLocal { id, root, .. } => Ok(Marked::new(
            Arc::new(LocalDisk::open(id, root)),
            Duration::ZERO,
        )),
        Target::S3 {
            id,
            endpoint,
            region,
            bucket,
            prefix,
            access_key,
            secret_key,
            delete_access_key,
            delete_secret_key,
            conditional_writes,
            ..
        } => {
            let client =
                |access: &Secret, secret: &Secret| -> Result<Arc<dyn ObjectStore>, String> {
                    let store = AmazonS3Builder::new()
                        .with_endpoint(endpoint)
                        .with_region(region)
                        .with_bucket_name(bucket)
                        .with_access_key_id(access.value()?)
                        .with_secret_access_key(secret.value()?)
                        .with_allow_http(endpoint.starts_with("http://"))
                        .with_virtual_hosted_style_request(false)
                        .build()
                        .map_err(|e| format!("target {id}: {e}"))?;
                    Ok(Arc::new(store))
                };
            let store = client(access_key, secret_key)?;
            let deleter = match (delete_access_key, delete_secret_key) {
                (Some(access), Some(secret)) => client(access, secret)?,
                _ => {
                    tracing::info!(
                        "target {id} has no credentials of its own for deletions; \
                         the ordinary ones delete too"
                    );
                    store.clone()
                }
            };
            let target = S3Target {
                id: id.clone(),
                location: format!("s3://{bucket}/{prefix}"),
                hint: drive_archive::kit::Location::s3(bucket, prefix, endpoint, region),
                prefix: prefix.trim_matches('/').to_string(),
                store,
                deleter,
                conditional_writes: *conditional_writes,
                throttled: AtomicU64::new(0),
                said: None,
            };
            Ok(Marked::new(Arc::new(target), Duration::from_secs(300)))
        }
    }
}

// ---------------------------------------------------------------------------
// The mark of a target

/// Where a target says which one it is. It is not part of the archive
/// format: no reader looks for it, and an archive without it is whole.
pub const MARK_KEY: &str = "archive/target.json";

/// A target with the mark that it got when it was first used. Without it, an
/// empty folder in the place of a disk that is not mounted would count as
/// the target: it would answer that every object is missing and take new
/// ones. A target that does not show its mark is away.
pub struct Marked {
    inner: Arc<dyn StorageAdapter>,
    expected: RwLock<Option<Bytes>>,
    /// When the mark was last seen, and for how long that is good.
    seen: Mutex<Option<Instant>>,
    keep: Duration,
    /// What went through, for the metrics.
    pub traffic: Traffic,
}

impl Marked {
    fn new(inner: Arc<dyn StorageAdapter>, keep: Duration) -> Self {
        Self {
            inner,
            expected: RwLock::new(None),
            seen: Mutex::new(None),
            keep,
            traffic: Traffic::default(),
        }
    }

    pub fn id(&self) -> &str {
        self.inner.target_id()
    }

    /// Counts an operation, with the bytes that it moved.
    fn note<T>(
        &self,
        r: StorageResult<T>,
        moved: impl FnOnce(&T) -> (usize, usize),
    ) -> StorageResult<T> {
        let add = |a: &AtomicU64, n: usize| a.fetch_add(n as u64, Ordering::Relaxed);
        add(&self.traffic.operations, 1);
        match &r {
            Ok(x) => {
                let (read, written) = moved(x);
                add(&self.traffic.read, read);
                add(&self.traffic.written, written);
            }
            Err(StorageError::Failed(_) | StorageError::Damaged(_)) => {
                add(&self.traffic.failures, 1);
            }
            Err(StorageError::Conflict(_) | StorageError::InvalidRange) => {}
        }
        r
    }

    /// The target without the question for its mark.
    pub fn bare(&self) -> &dyn StorageAdapter {
        self.inner.as_ref()
    }

    /// The mark that the target must show, once it is known.
    pub fn expect(&self, mark: Bytes) {
        *self.expected.write().expect("mark") = Some(mark);
    }

    pub fn known(&self) -> bool {
        self.expected.read().expect("mark").is_some()
    }

    async fn look(&self) -> StorageResult<()> {
        *self.seen.lock().expect("mark") = None;
        let away = |why: &str| StorageError::Failed(format!("{}: {why}", self.inner.target_id()));
        let Some(expected) = self.expected.read().expect("mark").clone() else {
            return Err(away("this storage has not been taken into use"));
        };
        match self.inner.read(MARK_KEY, 4096).await {
            Ok(Some(b)) if b == expected => {
                *self.seen.lock().expect("mark") = Some(Instant::now());
                Ok(())
            }
            Ok(Some(_)) | Err(StorageError::Conflict(_)) => {
                Err(away("this is another storage: its mark differs"))
            }
            Ok(None) => Err(away("it does not show its mark; is the disk mounted?")),
            Err(e) => Err(e),
        }
    }

    async fn here(&self) -> StorageResult<()> {
        let seen = *self.seen.lock().expect("mark");
        if seen.is_some_and(|t| t.elapsed() < self.keep) {
            return Ok(());
        }
        self.look().await
    }
}

/// Every operation on the target itself, but a write, a deletion and the
/// answer that nothing is there count only from a target with its mark.
#[async_trait]
impl StorageAdapter for Marked {
    fn target_id(&self) -> &str {
        self.inner.target_id()
    }

    fn kind(&self) -> &str {
        self.inner.kind()
    }

    fn location(&self) -> String {
        self.inner.location()
    }

    fn hint(&self) -> String {
        self.inner.hint()
    }

    async fn write_new(&self, key: &str, bytes: Bytes) -> StorageResult<Written> {
        self.here().await?;
        let len = bytes.len();
        let r = self.inner.write_new(key, bytes).await;
        self.note(r, |w| (0, if *w == Written::Created { len } else { 0 }))
    }

    async fn stat(&self, key: &str) -> StorageResult<Option<ObjectStat>> {
        let found = self.note(self.inner.stat(key).await, |_| (0, 0))?;
        if found.is_none() {
            self.here().await?;
        }
        Ok(found)
    }

    async fn range_read(
        &self,
        key: &str,
        range: Range<u64>,
        version: Option<&str>,
    ) -> StorageResult<Bytes> {
        let r = self.inner.range_read(key, range, version).await;
        self.note(r, |b| (b.len(), 0))
    }

    async fn read(&self, key: &str, limit: u64) -> StorageResult<Option<Bytes>> {
        let r = self.inner.read(key, limit).await;
        let found = self.note(r, |b| (b.as_ref().map_or(0, Bytes::len), 0))?;
        if found.is_none() {
            self.here().await?;
        }
        Ok(found)
    }

    async fn list_for_recovery(
        &self,
        prefix: &str,
        after: Option<&str>,
        page: usize,
    ) -> StorageResult<Vec<String>> {
        let r = self.inner.list_for_recovery(prefix, after, page).await;
        let keys = self.note(r, |_| (0, 0))?;
        if keys.is_empty() {
            self.here().await?;
        }
        Ok(keys)
    }

    async fn delete_exact_replica(&self, key: &str, version: Option<&str>) -> StorageResult<()> {
        self.here().await?;
        let r = self.inner.delete_exact_replica(key, version).await;
        self.note(r, |_| (0, 0))
    }

    async fn replace_damaged(&self, key: &str, bytes: Bytes) -> StorageResult<()> {
        self.here().await?;
        let len = bytes.len();
        let r = self.inner.replace_damaged(key, bytes).await;
        self.note(r, |_| (0, len))
    }

    async fn probe(&self) -> StorageResult<()> {
        self.look().await
    }

    async fn space(&self) -> StorageResult<Option<Space>> {
        // The disk below a mount point is another disk.
        self.here().await?;
        self.inner.space().await
    }

    async fn sweep(&self) -> StorageResult<usize> {
        self.here().await?;
        self.inner.sweep().await
    }
}

fn check_key(key: &str) -> StorageResult<()> {
    drive_archive::source::check_key(key).map_err(|e| StorageError::Failed(e.message))
}

// ---------------------------------------------------------------------------
// Server-local disk

/// A directory on the server. A write goes to a temporary file in the same
/// directory, is synced, is linked into place without replacing anything,
/// and the directory is synced.
pub struct LocalDisk {
    id: String,
    root: PathBuf,
}

impl LocalDisk {
    /// The folder is made with the first write, never by opening it.
    pub fn open(id: &str, root: &Path) -> Self {
        Self {
            id: id.into(),
            root: root.to_path_buf(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path(&self, key: &str) -> StorageResult<PathBuf> {
        check_key(key)?;
        Ok(self.root.join(key))
    }
}

fn sync_dir(dir: &Path) -> std::io::Result<()> {
    fs::File::open(dir)?.sync_all()
}

/// Makes a folder with the folders above it. The entry of each new one is
/// synced in its parent before the next: a power cut then never takes a
/// folder whose files count as stored.
fn make_dirs(
    dir: &Path,
    sync: &mut dyn FnMut(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let parent = dir.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(p) = parent {
        make_dirs(p, sync)?;
    }
    match fs::create_dir(dir) {
        // Another writer made it, and may not have synced it yet.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && dir.is_dir() => {}
        r => r?,
    }
    sync(parent.unwrap_or(Path::new(".")))
}

/// The writer of these bytes may have stopped before it synced them.
fn settle(path: &Path, dir: &Path) -> std::io::Result<Written> {
    fs::File::open(path)?.sync_all()?;
    sync_dir(dir)?;
    Ok(Written::Existing)
}

/// How a file starts that a write has not finished.
const UNFINISHED: &str = ".tmp-";

/// How long an unfinished file may still belong to a write.
const UNFINISHED_AGE: Duration = Duration::from_secs(86400);

/// Removes the old unfinished files below a folder.
fn sweep_dir(dir: &Path) -> std::io::Result<usize> {
    let mut removed = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            removed += sweep_dir(&entry.path())?;
        } else if kind.is_file() && entry.file_name().to_string_lossy().starts_with(UNFINISHED) {
            // A write that ends meanwhile removes its file itself.
            let Ok(changed) = entry.metadata().and_then(|m| m.modified()) else {
                continue;
            };
            if changed.elapsed().is_ok_and(|age| age > UNFINISHED_AGE) {
                fs::remove_file(entry.path())?;
                removed += 1;
            }
        }
    }
    Ok(removed)
}

fn write_new_file(path: &Path, bytes: &[u8]) -> StorageResult<Written> {
    let fail = |e: std::io::Error| StorageError::Failed(format!("{}: {e}", path.display()));
    let dir = path
        .parent()
        .ok_or_else(|| StorageError::Failed("a key has no directory".into()))?;
    if let Some(existing) = read_file(path, bytes.len() as u64 + 1)? {
        return if existing == bytes {
            settle(path, dir).map_err(fail)
        } else {
            Err(StorageError::Conflict(format!(
                "{} exists with other bytes",
                path.display()
            )))
        };
    }
    make_dirs(dir, &mut |d| sync_dir(d)).map_err(fail)?;
    let tmp = dir.join(format!("{UNFINISHED}{}", drive_archive::Id::random().hex()));
    let result = (|| -> std::io::Result<Written> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        crate::fault::point("local-before-link");
        // A hard link never replaces an existing file, so two writers of
        // one key cannot both win.
        match fs::hard_link(&tmp, path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                fs::remove_file(&tmp)?;
                return Ok(Written::Existing);
            }
            Err(e) => return Err(e),
        }
        fs::remove_file(&tmp)?;
        sync_dir(dir)?;
        Ok(Written::Created)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    match result.map_err(fail)? {
        Written::Created => Ok(Written::Created),
        // Another writer linked the key first: it holds the same bytes or
        // the write is a conflict.
        Written::Existing => match read_file(path, bytes.len() as u64 + 1)? {
            Some(existing) if existing == bytes => settle(path, dir).map_err(fail),
            _ => Err(StorageError::Conflict(format!(
                "{} exists with other bytes",
                path.display()
            ))),
        },
    }
}

/// A file of the test that the armed fault makes unreadable, as a bad
/// sector does.
const BAD_SECTOR: &[u8] = b"bad sector";

fn read_failed(path: &Path, e: std::io::Error) -> StorageError {
    const EIO: i32 = 5;
    let text = format!("{}: {e}", path.display());
    match e.raw_os_error() {
        Some(EIO) => StorageError::Damaged(text),
        _ => StorageError::Failed(text),
    }
}

fn read_file(path: &Path, limit: u64) -> StorageResult<Option<Vec<u8>>> {
    match fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(StorageError::Failed(format!("{}: {e}", path.display()))),
        Ok(m) if m.len() > limit => {
            return Err(StorageError::Conflict(format!(
                "{} is larger than {limit} bytes",
                path.display()
            )))
        }
        Ok(_) => {}
    }
    let bytes = fs::read(path).map_err(|e| read_failed(path, e))?;
    if crate::fault::armed("bad-sectors") && bytes.starts_with(BAD_SECTOR) {
        return Err(read_failed(path, std::io::Error::from_raw_os_error(5)));
    }
    Ok(Some(bytes))
}

/// Writes the bytes beside the file and renames them over it.
fn replace_file(path: &Path, bytes: &[u8]) -> StorageResult<()> {
    let fail = |e: std::io::Error| StorageError::Failed(format!("{}: {e}", path.display()));
    let dir = path
        .parent()
        .ok_or_else(|| StorageError::Failed("a key has no directory".into()))?;
    let tmp = dir.join(format!("{UNFINISHED}{}", drive_archive::Id::random().hex()));
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        sync_dir(dir)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(fail)
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> StorageResult<T> + Send + 'static,
) -> StorageResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| StorageError::Failed(format!("storage task: {e}")))?
}

#[async_trait]
impl StorageAdapter for LocalDisk {
    fn target_id(&self) -> &str {
        &self.id
    }

    fn kind(&self) -> &str {
        "server-local"
    }

    fn location(&self) -> String {
        self.root.display().to_string()
    }

    fn hint(&self) -> String {
        self.location()
    }

    async fn write_new(&self, key: &str, bytes: Bytes) -> StorageResult<Written> {
        let path = self.path(key)?;
        blocking(move || write_new_file(&path, &bytes)).await
    }

    async fn stat(&self, key: &str) -> StorageResult<Option<ObjectStat>> {
        let path = self.path(key)?;
        blocking(move || match fs::metadata(&path) {
            Ok(m) => Ok(Some(ObjectStat {
                length: m.len(),
                version: None,
            })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StorageError::Failed(format!("{}: {e}", path.display()))),
        })
        .await
    }

    async fn range_read(
        &self,
        key: &str,
        range: Range<u64>,
        _version: Option<&str>,
    ) -> StorageResult<Bytes> {
        use std::io::{Read, Seek, SeekFrom};
        let path = self.path(key)?;
        blocking(move || {
            let fail = |e: std::io::Error| StorageError::Failed(format!("{}: {e}", path.display()));
            let mut file = fs::File::open(&path).map_err(fail)?;
            let len = file.metadata().map_err(fail)?.len();
            if range.start > range.end || range.end > len {
                return Err(StorageError::InvalidRange);
            }
            file.seek(SeekFrom::Start(range.start)).map_err(fail)?;
            let mut out = vec![0u8; (range.end - range.start) as usize];
            file.read_exact(&mut out).map_err(fail)?;
            Ok(Bytes::from(out))
        })
        .await
    }

    async fn read(&self, key: &str, limit: u64) -> StorageResult<Option<Bytes>> {
        let path = self.path(key)?;
        blocking(move || Ok(read_file(&path, limit)?.map(Bytes::from))).await
    }

    async fn list_for_recovery(
        &self,
        prefix: &str,
        after: Option<&str>,
        page: usize,
    ) -> StorageResult<Vec<String>> {
        let dir = self.path(prefix.trim_end_matches('/'))?;
        let prefix = format!("{}/", prefix.trim_end_matches('/'));
        let after = after.map(str::to_string);
        blocking(move || {
            let entries = match fs::read_dir(&dir) {
                Ok(e) => e,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(e) => return Err(StorageError::Failed(format!("{}: {e}", dir.display()))),
            };
            let mut keys: Vec<String> = entries
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| !n.starts_with('.'))
                .map(|n| format!("{prefix}{n}"))
                .filter(|k| after.as_ref().is_none_or(|a| k > a))
                .collect();
            keys.sort();
            keys.truncate(page);
            Ok(keys)
        })
        .await
    }

    async fn delete_exact_replica(&self, key: &str, _version: Option<&str>) -> StorageResult<()> {
        let path = self.path(key)?;
        blocking(move || {
            fs::remove_file(&path)
                .map_err(|e| StorageError::Failed(format!("{}: {e}", path.display())))?;
            if let Some(dir) = path.parent() {
                sync_dir(dir).map_err(|e| StorageError::Failed(e.to_string()))?;
            }
            Ok(())
        })
        .await
    }

    async fn replace_damaged(&self, key: &str, bytes: Bytes) -> StorageResult<()> {
        let path = self.path(key)?;
        blocking(move || replace_file(&path, &bytes)).await
    }

    async fn probe(&self) -> StorageResult<()> {
        self.stat(MARK_KEY).await.map(|_| ())
    }

    async fn space(&self) -> StorageResult<Option<Space>> {
        let root = self.root.clone();
        blocking(move || {
            let s = rustix::fs::statvfs(&root)
                .map_err(|e| StorageError::Failed(format!("{}: {e}", root.display())))?;
            Ok(Some(Space {
                total: s.f_blocks * s.f_frsize,
                free: s.f_bavail * s.f_frsize,
            }))
        })
        .await
    }

    async fn sweep(&self) -> StorageResult<usize> {
        let dir = self.path("archive")?;
        blocking(move || match sweep_dir(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
            r => r.map_err(|e| StorageError::Failed(format!("{}: {e}", dir.display()))),
        })
        .await
    }
}

// ---------------------------------------------------------------------------
// S3

/// A private S3-compatible bucket through the Apache object_store crate.
pub struct S3Target {
    id: String,
    location: String,
    hint: String,
    prefix: String,
    store: Arc<dyn ObjectStore>,
    /// The client that deletes, with its own identity where one is set.
    deleter: Arc<dyn ObjectStore>,
    conditional_writes: bool,
    throttled: AtomicU64,
    /// For the storage of a customer: the last failure in one sentence, which
    /// holds nothing of an answer. The text of an error can hold more.
    said: Option<Arc<Mutex<String>>>,
}

/// What a customer learns of a failure of their storage.
fn sentence(e: &object_store::Error) -> String {
    match status_of(e) {
        Some(s @ (401 | 403)) => format!("the storage refuses these credentials (status {s})"),
        Some(404) => "the storage has no such bucket (status 404)".into(),
        Some(s @ (429 | 503)) => format!("the storage asks to slow down (status {s})"),
        Some(s @ 300..=399) => {
            format!("the storage points to another address (status {s}); name that one")
        }
        Some(s) => format!("the storage answers with an error (status {s})"),
        None => {
            let mut at: Option<&(dyn std::error::Error + 'static)> = Some(e);
            while let Some(x) = at {
                if x.to_string() == crate::outside::NOT_PUBLIC {
                    return crate::outside::NOT_PUBLIC.into();
                }
                at = x.source();
            }
            "the storage does not answer".into()
        }
    }
}

/// Where the storage of a customer is.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Place {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
}

/// Opens the storage of a customer, with the last failure in one sentence.
/// The service never deletes there.
pub fn open_outside(
    id: &str,
    place: &Place,
    access: &str,
    secret: &str,
    private: bool,
) -> Result<(Marked, Arc<Mutex<String>>), String> {
    let store: Arc<dyn ObjectStore> = Arc::new(
        AmazonS3Builder::new()
            .with_endpoint(&place.endpoint)
            .with_region(&place.region)
            .with_bucket_name(&place.bucket)
            .with_access_key_id(access)
            .with_secret_access_key(secret)
            .with_allow_http(private)
            .with_virtual_hosted_style_request(false)
            .with_http_connector(crate::outside::Outside { private })
            .with_retry(object_store::RetryConfig {
                max_retries: 2,
                retry_timeout: Duration::from_secs(20),
                ..Default::default()
            })
            .build()
            .map_err(|_| "the storage cannot be used like this")?,
    );
    let said = Arc::new(Mutex::new(String::new()));
    let target = S3Target {
        id: id.into(),
        location: format!("s3://{}/{}", place.bucket, place.prefix),
        hint: drive_archive::kit::Location::s3(
            &place.bucket,
            &place.prefix,
            &place.endpoint,
            &place.region,
        ),
        prefix: place.prefix.clone(),
        deleter: store.clone(),
        store,
        conditional_writes: false,
        throttled: AtomicU64::new(0),
        said: Some(said.clone()),
    };
    Ok((
        Marked::new(Arc::new(target), Duration::from_secs(300)),
        said,
    ))
}

impl S3Target {
    fn path(&self, key: &str) -> StorageResult<ObjectPath> {
        check_key(key)?;
        let full = if self.prefix.is_empty() {
            key.to_string()
        } else {
            format!("{}/{key}", self.prefix)
        };
        ObjectPath::parse(full).map_err(|e| StorageError::Failed(e.to_string()))
    }

    /// Whatever asks for it, nothing that a customer holds goes or changes.
    fn not_of_a_customer(&self) -> StorageResult<()> {
        if self.said.is_none() {
            return Ok(());
        }
        Err(StorageError::Failed(
            "the service never deletes or replaces anything at the storage of a customer".into(),
        ))
    }

    fn failed(&self, e: object_store::Error) -> StorageError {
        if matches!(status_of(&e), Some(429 | 503)) {
            self.throttled.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(said) = &self.said {
            let text = sentence(&e);
            text.clone_into(&mut said.lock().expect("said"));
            return StorageError::Failed(text);
        }
        StorageError::Failed(format!("s3: {e}"))
    }

    /// What a failed ranged read means. Only the status of the answer says
    /// that the range is wrong; the text also holds the address.
    fn range_failed(&self, status: Option<u16>, e: object_store::Error) -> StorageError {
        if status == Some(416) {
            StorageError::InvalidRange
        } else {
            self.failed(e)
        }
    }

    /// Compares the object at `key` with `bytes` by length and digest.
    async fn compare(&self, key: &str, bytes: &[u8]) -> StorageResult<Option<bool>> {
        match self.read(key, bytes.len() as u64).await {
            Ok(Some(existing)) => Ok(Some(existing.as_ref() == bytes)),
            Ok(None) => Ok(None),
            Err(StorageError::Conflict(_)) => Ok(Some(false)),
            Err(e) => Err(e),
        }
    }
}

/// The HTTP status of the answer that an error stands for.
fn status_of(e: &object_store::Error) -> Option<u16> {
    let mut at: &(dyn std::error::Error + 'static) = e;
    loop {
        if let Some(r) = at.downcast_ref::<RetryError>() {
            return r.status().map(|s| s.as_u16());
        }
        at = at.source()?;
    }
}

#[async_trait]
impl StorageAdapter for S3Target {
    fn target_id(&self) -> &str {
        &self.id
    }

    fn kind(&self) -> &str {
        "s3"
    }

    fn location(&self) -> String {
        self.location.clone()
    }

    fn hint(&self) -> String {
        self.hint.clone()
    }

    fn throttled(&self) -> u64 {
        self.throttled.load(Ordering::Relaxed)
    }

    async fn write_new(&self, key: &str, bytes: Bytes) -> StorageResult<Written> {
        let path = self.path(key)?;
        // Where the provider cannot refuse an existing key, check first.
        if !self.conditional_writes {
            match self.compare(key, &bytes).await? {
                Some(true) => return Ok(Written::Existing),
                Some(false) => {
                    return Err(StorageError::Conflict(format!(
                        "{key} exists with other bytes"
                    )))
                }
                None => {}
            }
        }
        let mode = if self.conditional_writes {
            PutMode::Create
        } else {
            PutMode::Overwrite
        };
        let result = self
            .store
            .put_opts(
                &path,
                PutPayload::from_bytes(bytes.clone()),
                PutOptions {
                    mode,
                    ..Default::default()
                },
            )
            .await;
        match result {
            Ok(_) => Ok(Written::Created),
            Err(object_store::Error::AlreadyExists { .. }) => {
                match self.compare(key, &bytes).await? {
                    Some(true) => Ok(Written::Existing),
                    _ => Err(StorageError::Conflict(format!(
                        "{key} exists with other bytes"
                    ))),
                }
            }
            // An uncertain result is settled by the stored object.
            Err(e) => match self.compare(key, &bytes).await {
                Ok(Some(true)) => Ok(Written::Created),
                _ => Err(self.failed(e)),
            },
        }
    }

    async fn stat(&self, key: &str) -> StorageResult<Option<ObjectStat>> {
        match self.store.head(&self.path(key)?).await {
            Ok(meta) => Ok(Some(ObjectStat {
                length: meta.size,
                version: meta.version,
            })),
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(e) => Err(self.failed(e)),
        }
    }

    async fn range_read(
        &self,
        key: &str,
        range: Range<u64>,
        version: Option<&str>,
    ) -> StorageResult<Bytes> {
        let options = GetOptions {
            range: Some(GetRange::Bounded(range.start..range.end)),
            version: version.map(str::to_string),
            ..Default::default()
        };
        match self.store.get_opts(&self.path(key)?, options).await {
            Ok(r) => r.bytes().await.map_err(|e| self.failed(e)),
            Err(e) => Err(self.range_failed(status_of(&e), e)),
        }
    }

    async fn read(&self, key: &str, limit: u64) -> StorageResult<Option<Bytes>> {
        let path = self.path(key)?;
        // The answer names the size before its body is read.
        match self.store.get(&path).await {
            Ok(r) if r.meta.size > limit => Err(StorageError::Conflict(format!(
                "{key} is larger than {limit} bytes"
            ))),
            Ok(r) => r.bytes().await.map(Some).map_err(|e| self.failed(e)),
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(e) => Err(self.failed(e)),
        }
    }

    async fn list_for_recovery(
        &self,
        prefix: &str,
        after: Option<&str>,
        page: usize,
    ) -> StorageResult<Vec<String>> {
        let dir = self.path(prefix.trim_end_matches('/'))?;
        let strip = if self.prefix.is_empty() {
            String::new()
        } else {
            format!("{}/", self.prefix)
        };
        // The provider lists in the order of the keys, and only the requests
        // that the page needs are sent.
        let listed = match after {
            Some(a) => self.store.list_with_offset(Some(&dir), &self.path(a)?),
            None => self.store.list(Some(&dir)),
        };
        let below = format!("{}/", dir);
        let mut listed = listed.try_filter(|m| {
            let key = m.location.as_ref();
            // Files of the folder itself.
            let direct = key.strip_prefix(&below).is_some_and(|n| !n.contains('/'));
            std::future::ready(direct)
        });
        let mut keys = Vec::new();
        while keys.len() < page {
            let Some(m) = listed.try_next().await.map_err(|e| self.failed(e))? else {
                break;
            };
            let key = m.location.to_string();
            keys.push(key.strip_prefix(&strip).unwrap_or(&key).to_string());
        }
        Ok(keys)
    }

    async fn delete_exact_replica(&self, key: &str, _version: Option<&str>) -> StorageResult<()> {
        self.not_of_a_customer()?;
        self.deleter
            .delete(&self.path(key)?)
            .await
            .map_err(|e| self.failed(e))
    }

    async fn replace_damaged(&self, key: &str, bytes: Bytes) -> StorageResult<()> {
        self.not_of_a_customer()?;
        self.store
            .put(&self.path(key)?, PutPayload::from_bytes(bytes))
            .await
            .map(|_| ())
            .map_err(|e| self.failed(e))
    }

    async fn probe(&self) -> StorageResult<()> {
        self.stat(MARK_KEY).await.map(|_| ())
    }
}

/// Lists every key below a prefix, across pages.
pub async fn list_all(adapter: &dyn StorageAdapter, prefix: &str) -> StorageResult<Vec<String>> {
    let mut out = Vec::new();
    loop {
        let page = adapter
            .list_for_recovery(prefix, out.last().map(String::as_str), 1000)
            .await?;
        if page.is_empty() {
            return Ok(out);
        }
        out.extend(page);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_above_each_new_folder_is_synced() {
        let tmp = tempfile::tempdir().unwrap();
        let mut synced = Vec::new();
        let dir = tmp.path().join("a/b/c");
        make_dirs(&dir, &mut |d| {
            synced.push(d.to_path_buf());
            Ok(())
        })
        .unwrap();
        assert!(dir.is_dir());
        let root = tmp.path();
        assert_eq!(synced, [root.into(), root.join("a"), root.join("a/b")]);
        make_dirs(&dir, &mut |_| panic!("nothing is new")).unwrap();
    }

    #[tokio::test]
    async fn a_wrong_range_is_told_from_an_outage_by_the_status() {
        let (target, _) = provider(500, Vec::new()).await;
        let outage = || object_store::Error::Generic {
            store: "S3",
            source: "Error performing GET /objects/416abc in 1ms - 503 Range".into(),
        };
        let failed = |status| target.range_failed(status, outage());
        assert!(matches!(failed(Some(503)), StorageError::Failed(_)));
        assert!(matches!(failed(None), StorageError::Failed(_)));
        assert!(matches!(failed(Some(416)), StorageError::InvalidRange));
    }

    /// Answers every request with one status, and counts them. A list is
    /// answered from `keys`, at most 1000 at a time, as S3 does.
    async fn provider(status: u16, keys: Vec<String>) -> (S3Target, Arc<Mutex<Vec<String>>>) {
        use axum::http::StatusCode;
        use axum::response::IntoResponse;
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
            let query = uri.query().unwrap_or_default().to_string();
            seen.lock().unwrap().push(query.clone());
            let of = |name: &str| {
                query
                    .split('&')
                    .find_map(|p| p.strip_prefix(&format!("{name}=")))
                    .map(|v| v.replace("%2F", "/"))
            };
            let answer = if query.contains("list-type=2") {
                let after = of("continuation-token").or(of("start-after"));
                let left: Vec<&String> = keys
                    .iter()
                    .filter(|k| after.as_ref().is_none_or(|a| *k > a))
                    .collect();
                let page = &left[..left.len().min(1000)];
                let mut xml = String::from("<ListBucketResult>");
                for k in page {
                    xml += &format!(
                        "<Contents><Key>{k}</Key><Size>1</Size>\
                         <LastModified>2026-01-01T00:00:00.000Z</LastModified><ETag>x</ETag></Contents>"
                    );
                }
                if left.len() > page.len() {
                    xml += &format!(
                        "<NextContinuationToken>{}</NextContinuationToken>",
                        page[page.len() - 1]
                    );
                }
                (StatusCode::OK, xml + "</ListBucketResult>").into_response()
            } else {
                StatusCode::from_u16(status).unwrap().into_response()
            };
            async move { answer }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let store: Arc<dyn ObjectStore> = Arc::new(
            AmazonS3Builder::new()
                .with_endpoint(format!("http://{addr}"))
                .with_region("test")
                .with_bucket_name("b")
                .with_access_key_id("a")
                .with_secret_access_key("s")
                .with_allow_http(true)
                .with_retry(object_store::RetryConfig {
                    max_retries: 0,
                    ..Default::default()
                })
                .build()
                .unwrap(),
        );
        let target = S3Target {
            id: "t".into(),
            location: String::new(),
            hint: String::new(),
            prefix: "p".into(),
            store: store.clone(),
            deleter: store,
            conditional_writes: true,
            throttled: AtomicU64::new(0),
            said: None,
        };
        (target, asked)
    }

    /// A provider learns nothing beyond the key and the ciphertext.
    #[tokio::test]
    async fn requests_carry_no_metadata() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let kept = seen.clone();
        let app = axum::Router::new().fallback(
            move |method: axum::http::Method, headers: axum::http::HeaderMap| {
                let mut seen = kept.lock().unwrap();
                for (name, value) in &headers {
                    let value = value.to_str().unwrap().to_string();
                    seen.push((method.to_string(), name.to_string(), value));
                }
                async {
                    [
                        ("etag", "x"),
                        ("last-modified", "Thu, 01 Jan 2026 00:00:00 GMT"),
                    ]
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for conditional in [false, true] {
            let target: Target = toml::from_str(&format!(
                "kind = \"s3\"\nid = \"t\"\nendpoint = \"http://{addr}\"\nregion = \"r\"\n\
                 bucket = \"b\"\nprefix = \"\"\naccess_key = \"a\"\nsecret_key = \"s\"\n\
                 conditional_writes = {conditional}\n"
            ))
            .unwrap();
            let marked = open(&target).unwrap();
            let t = marked.bare();
            let key = "archive/objects/v/o";
            let _ = t.write_new(key, Bytes::from_static(b"cipher")).await;
            let _ = t.replace_damaged(key, Bytes::from_static(b"cipher")).await;
            let _ = t.stat(key).await;
            let _ = t.read(key, 10).await;
            let _ = t.range_read(key, 0..1, None).await;
            let _ = t.delete_exact_replica(key, None).await;
        }
        let known = [
            "host",
            "authorization",
            "user-agent",
            "accept",
            "accept-encoding",
            "content-length",
            "content-type",
            "range",
            "if-none-match",
            "x-amz-date",
            "x-amz-content-sha256",
            // Of the list of keys to delete.
            "content-md5",
            "x-amz-checksum-sha256",
        ];
        let seen = seen.lock().unwrap();
        // The client deletes with the list request of the protocol.
        for method in ["PUT", "GET", "HEAD", "POST"] {
            assert!(seen.iter().any(|(m, _, _)| m == method), "{method}");
        }
        for (method, name, value) in seen.iter() {
            assert!(known.contains(&name.as_str()), "{method} {name}: {value}");
            if name == "content-type" && method == "PUT" {
                assert_eq!(value, "application/octet-stream");
            }
        }
    }

    #[tokio::test]
    async fn the_provider_says_whether_a_range_is_wrong() {
        for (status, wrong) in [(503, false), (416, true)] {
            let (target, _) = provider(status, Vec::new()).await;
            let r = target.range_read("archive/objects/416", 0..9, None).await;
            assert_eq!(matches!(r, Err(StorageError::InvalidRange)), wrong, "{r:?}");
            assert_eq!(matches!(r, Err(StorageError::Failed(_))), !wrong, "{r:?}");
            assert_eq!(
                target.throttled(),
                u64::from(!wrong),
                "503 asks to slow down"
            );
        }
    }

    #[tokio::test]
    async fn a_page_costs_no_more_requests_than_it_needs() {
        let mut keys: Vec<String> = (0..2500)
            .map(|i| format!("p/archive/records/v/{i:05}"))
            .collect();
        keys.push("p/archive/records/v/02499x/below".into());
        keys.push("p/archive/records/w/other".into());
        let (target, asked) = provider(500, keys).await;
        let all = list_all(&target, "archive/records/v/").await.unwrap();
        assert_eq!(all.len(), 2500);
        assert_eq!(all[2499], "archive/records/v/02499");
        assert!(asked.lock().unwrap().len() <= 4, "{asked:?}");
        asked.lock().unwrap().clear();
        let one = target
            .list_for_recovery("archive/records/v/", None, 1)
            .await
            .unwrap();
        assert_eq!(one, ["archive/records/v/00000"]);
        assert_eq!(asked.lock().unwrap().len(), 1);
    }
}
