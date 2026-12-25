//! The transfer journal: the durable checkpoint of the daemon and its
//! authority for what it has done. SQLite in WAL mode with full
//! synchronization and one writer. Source paths, names and other local
//! metadata are encrypted with the journal key from the keystore. The
//! journal never holds a private key, a recovery kit or a grant URL.

use std::collections::HashMap;
use std::path::Path;

use drive_archive::crypto::{self, Identity};
use drive_archive::{Digest, Id};
use rusqlite::{params, Connection, OptionalExtension};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::batch::Collision;

/// The oldest SQLite that the journal accepts.
pub const MINIMUM_SQLITE: (u32, u32, u32) = (3, 51, 3);

/// How often the previews of an upload are tried.
const PREVIEW_TRIES: i64 = 5;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS jobs (
    id INTEGER PRIMARY KEY,
    operation_id BLOB NOT NULL UNIQUE,
    direction TEXT NOT NULL,
    state TEXT NOT NULL,
    reason TEXT NOT NULL DEFAULT '',
    meta BLOB NOT NULL,
    size INTEGER NOT NULL,
    version_id BLOB,
    session_id BLOB,
    manifest_digest BLOB,
    revision INTEGER,
    segments_sent INTEGER NOT NULL DEFAULT 0,
    priority INTEGER NOT NULL DEFAULT 0,
    commit_sent INTEGER NOT NULL DEFAULT 0,
    partial INTEGER NOT NULL DEFAULT 0,
    done INTEGER NOT NULL DEFAULT 0,
    active_at INTEGER NOT NULL DEFAULT 0,
    incident TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS segments (
    job INTEGER NOT NULL REFERENCES jobs(id),
    idx INTEGER NOT NULL,
    plain_len INTEGER NOT NULL,
    plain_digest BLOB,
    attempt_id BLOB,
    object_id BLOB,
    cipher_len INTEGER,
    cipher_digest BLOB,
    confirmed INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (job, idx)
);
CREATE TABLE IF NOT EXISTS fences (
    session_id BLOB PRIMARY KEY,
    operation_id BLOB NOT NULL
);
-- The last check of every byte of a version, by the version alone.
CREATE TABLE IF NOT EXISTS checks (
    version_id BLOB PRIMARY KEY,
    at INTEGER NOT NULL,
    problem TEXT
);
-- Uploads whose previews are still to be made or asked for.
CREATE TABLE IF NOT EXISTS previews_due (
    job INTEGER PRIMARY KEY,
    manifest_digest BLOB NOT NULL,
    meta BLOB NOT NULL,
    tries INTEGER NOT NULL
);
-- Requests to upload whose jobs are not in the journal yet.
CREATE TABLE IF NOT EXISTS batches (
    id INTEGER PRIMARY KEY,
    request BLOB NOT NULL
);
-- What the daemon remembers beside the jobs, as JSON.
CREATE TABLE IF NOT EXISTS notes (
    name TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

/// A job that ended keeps how far it came, and none of its segments.
const ENDED: &str = "
CREATE TRIGGER IF NOT EXISTS job_ended AFTER UPDATE OF state ON jobs
WHEN NEW.state IN ('complete', 'canceled', 'failed')
    AND OLD.state NOT IN ('complete', 'canceled', 'failed')
BEGIN
    UPDATE jobs SET done = CASE NEW.state WHEN 'complete' THEN NEW.size ELSE
        (SELECT coalesce(sum(plain_len), 0) FROM segments WHERE job = NEW.id AND confirmed = 1)
        END WHERE id = NEW.id;
    DELETE FROM segments WHERE job = NEW.id;
END;
CREATE INDEX IF NOT EXISTS jobs_state ON jobs (state, id);
";

/// How long the list keeps a job that ended.
const KEEP_DAYS: i64 = 30;

/// The local metadata of a job, kept encrypted.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Meta {
    pub source: String,
    /// The vault folder that receives the file.
    pub dest: String,
    pub name: String,
    /// The fingerprint of the source when it was queued; zero for a
    /// download.
    pub fingerprint: Fingerprint,
    /// For a download, the revision that committed the pinned version.
    #[serde(default)]
    pub revision: u64,
    /// For an upload, the identifier of the folder: it stays the same when
    /// the folder is renamed or moved. Older jobs have only the path.
    #[serde(default)]
    pub folder: Option<String>,
    /// For an upload, what happens when the folder has the name already.
    #[serde(default)]
    pub collision: Collision,
    /// For an upload, the head that this device knew when it was queued. A
    /// version that another device made after it is a conflict. Older jobs
    /// do not have it, and go on top.
    #[serde(default)]
    pub started: Option<u64>,
    /// The name of its own that the upload got beside the file, because
    /// another device changed that one meanwhile. Written before the commit.
    #[serde(default)]
    pub beside: Option<String>,
    /// For an upload, the names of the same source folder that only look
    /// like this one, or those that the person let stand beside it.
    #[serde(default)]
    pub alike: Vec<String>,
    /// For a download, the name in the vault and why the file here has
    /// another one.
    #[serde(default)]
    pub mapped: Option<(String, String)>,
    /// For a download that got another folder on another file system: the
    /// file with what came before, until its good ranges are copied.
    #[serde(default)]
    pub moved_from: Option<String>,
    /// For a job that the local files made and not a person; see `files`.
    #[serde(default)]
    pub origin: Option<crate::files::Origin>,
}

/// Stand for the names of a job in a reason: the paths and names themselves
/// are never in the journal in the clear.
const SOURCE: &str = "\u{1}s\u{1}";
const DEST: &str = "\u{1}d\u{1}";
const NAME: &str = "\u{1}n\u{1}";

impl Meta {
    /// A reason as the journal keeps it. What stands before the first colon
    /// says the kind of the problem and holds no name.
    pub fn veil(&self, why: &str) -> String {
        let kind = kind(why);
        let mut rest = why.strip_prefix(kind).unwrap_or(why).to_string();
        for (name, mark) in [
            (&self.source, SOURCE),
            (&self.dest, DEST),
            (&self.name, NAME),
        ] {
            // A mark is one character between two others, so that no short
            // name is found in one.
            if !name.is_empty() && !matches!(name.as_str(), "/" | "s" | "d" | "n" | "\u{1}") {
                rest = rest.replace(name.as_str(), mark);
            }
        }
        format!("{kind}{rest}")
    }

    pub fn unveil(&self, why: &str) -> String {
        why.replace(SOURCE, &self.source)
            .replace(DEST, &self.dest)
            .replace(NAME, &self.name)
    }
}

/// The part of a reason that says its kind, or nothing when it begins with
/// a path.
pub fn kind(why: &str) -> &str {
    let kind = why.split(": ").next().unwrap_or_default();
    if kind.contains('/') {
        ""
    } else {
        kind
    }
}

/// A veiled reason for somebody who may not see the names: its kind.
pub fn kind_of(why: &str) -> &str {
    match (why.contains('\u{1}'), kind(why)) {
        (false, _) => why,
        // It begins with a name.
        (true, kind) if kind.contains('\u{1}') => "",
        (true, kind) => kind,
    }
}

/// The identity of a source file as the system gives it.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Fingerprint {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_ns: i64,
    pub ctime_ns: i64,
}

impl Fingerprint {
    pub fn of(path: &Path) -> std::io::Result<Self> {
        let i = drive_system::disk::identity(path)?;
        Ok(Self {
            dev: i.device,
            ino: i.number,
            size: i.size,
            mtime_ns: i.modified_ns,
            ctime_ns: i.changed_ns,
        })
    }
}

impl Fingerprint {
    /// Whether `now` is the same state of the same file at `path`. A mount
    /// that a program serves, as one of another drive, can give a file a new
    /// identity at any time: there the size and the modified time decide.
    pub fn is_still(&self, now: &Self, path: &Path) -> bool {
        self == now
            || (self.size, self.mtime_ns) == (now.size, now.mtime_ns) && served_by_program(path)
    }
}

fn served_by_program(path: &Path) -> bool {
    if let Some(mount) = crate::hook!("DRIVE_TEST_PROGRAM_MOUNT") {
        return path.starts_with(mount);
    }
    drive_system::disk::served_by_program(path)
}

#[derive(Clone, Debug)]
pub struct Job {
    pub id: i64,
    pub operation_id: Id,
    pub direction: String,
    pub state: String,
    pub reason: String,
    pub meta: Vec<u8>,
    pub size: u64,
    pub version_id: Option<Id>,
    pub session_id: Option<Id>,
    pub manifest_digest: Option<Digest>,
    pub revision: Option<u64>,
    pub segments_sent: u64,
    /// 1 before the others, 0 normal, -1 after the others.
    pub priority: i64,
    /// An upload: its commit may have been sent. A download: its file gets
    /// the final name now.
    pub commit_sent: bool,
    /// The bytes that are safe: of an ended job, when it ended.
    pub done: u64,
    /// When its upload session last heard of it, in Unix seconds.
    pub active_at: u64,
    /// What went wrong on the way and was repaired, or is waited for.
    pub incident: String,
}

/// A download to queue: a version that is pinned and whose manifest was
/// authenticated.
pub struct NewDownload {
    /// Sealed; see [`Journal::seal`].
    pub meta: Vec<u8>,
    pub size: u64,
    pub version: Id,
    pub manifest: Digest,
    /// The length and the digest of each segment in the clear.
    pub plain: Vec<(u64, Digest)>,
}

#[derive(Clone, Debug)]
pub struct Segment {
    pub idx: u64,
    pub plain_len: u64,
    pub plain_digest: Option<Digest>,
    pub attempt_id: Option<Id>,
    pub object_id: Option<Id>,
    pub cipher_len: Option<u64>,
    pub cipher_digest: Option<Digest>,
    pub confirmed: bool,
}

/// The states that a restart moves to reconciling.
pub const RESUMABLE: &[&str] = &[
    "preparing",
    "transferring",
    "waitingForNetwork",
    "reconciling",
    "publishing",
];
/// The states that end a job.
pub const TERMINAL: &[&str] = &["complete", "canceled", "failed"];
const TERMINAL_SQL: &str = "('complete', 'canceled', 'failed')";

/// Which ended jobs leave the list.
pub enum Forget {
    One(i64),
    All,
    Old,
}

fn quoted(states: &[&str]) -> String {
    let list: Vec<String> = states.iter().map(|s| format!("'{s}'")).collect();
    list.join(",")
}

pub struct Journal {
    conn: Connection,
    /// Goes up with every change.
    changes: crate::events::Changes,
    /// What `checks` holds, for the views of a window.
    checks: HashMap<Id, Check>,
}

/// How the last check of a version ended: every byte was read back and
/// fits, or what the storage holds is missing or damaged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// Unix seconds.
    pub at: u64,
    pub problem: Option<String>,
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn id(b: Option<Vec<u8>>) -> Option<Id> {
    b.and_then(|b| Id::from_slice(&b).ok())
}

fn digest(b: Option<Vec<u8>>) -> Option<Digest> {
    b.and_then(|b| Digest::from_slice(&b).ok())
}

type Sql<T> = Result<T, String>;

fn sql(e: rusqlite::Error) -> String {
    if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull) {
        return "full disk: there is no space left for the list of transfers of the drive; \
                free some and try again"
            .into();
    }
    format!("journal: {e}")
}

impl Journal {
    pub fn open(path: &Path) -> Sql<Self> {
        let v = rusqlite::version_number() as u32;
        let have = (v / 1_000_000, v / 1000 % 1000, v % 1000);
        if have < MINIMUM_SQLITE {
            return Err(format!(
                "the journal needs SQLite {}.{}.{} or newer, this build has {}",
                MINIMUM_SQLITE.0,
                MINIMUM_SQLITE.1,
                MINIMUM_SQLITE.2,
                rusqlite::version()
            ));
        }
        let conn = Connection::open(path).map_err(sql)?;
        drive_system::private::close_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .map_err(sql)?;
        if mode != "wal" {
            return Err(format!(
                "the journal could not use WAL mode, it uses {mode}"
            ));
        }
        conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;")
            .map_err(sql)?;
        conn.execute_batch(SCHEMA).map_err(sql)?;
        // What journals of older versions lack.
        for (column, fill) in [
            ("priority", ""),
            (
                "commit_sent",
                "UPDATE jobs SET commit_sent = 1 WHERE direction = 'upload' AND \
                 manifest_digest IS NOT NULL;",
            ),
            (
                "partial",
                "UPDATE jobs SET partial = 1 WHERE direction = 'download' AND state <> 'complete';",
            ),
            (
                "done",
                "UPDATE jobs SET done = CASE state WHEN 'complete' THEN size ELSE \
                 (SELECT coalesce(sum(plain_len), 0) FROM segments WHERE job = jobs.id AND \
                 confirmed = 1) END WHERE state IN ('complete', 'canceled', 'failed'); \
                 DELETE FROM segments WHERE job IN (SELECT id FROM jobs WHERE state IN \
                 ('complete', 'canceled', 'failed'));",
            ),
            ("active_at", "UPDATE jobs SET active_at = updated_at;"),
            ("incident", ""),
        ] {
            let known: bool = conn
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM pragma_table_info('jobs') WHERE name = ?1)",
                    [column],
                    |r| r.get(0),
                )
                .map_err(sql)?;
            let of = match column {
                "incident" => "TEXT NOT NULL DEFAULT ''",
                _ => "INTEGER NOT NULL DEFAULT 0",
            };
            if !known {
                conn.execute_batch(&format!(
                    "BEGIN; ALTER TABLE jobs ADD COLUMN {column} {of}; {fill} COMMIT;"
                ))
                .map_err(sql)?;
            }
        }
        conn.execute_batch(ENDED).map_err(sql)?;
        // Before, a reason could hold a path or a name in the clear.
        conn.execute_batch(
            "PRAGMA secure_delete = ON;
             UPDATE jobs SET reason = substr(reason, 1, instr(reason, ': ') - 1)
                 WHERE NOT EXISTS (SELECT 1 FROM notes WHERE name = 'veiled')
                 AND (reason LIKE 'missing destination: %' OR reason LIKE 'name collision: %'
                     OR reason LIKE 'full disk: %' OR reason LIKE 'denied permission: %');
             UPDATE jobs SET reason = 'missing destination'
                 WHERE NOT EXISTS (SELECT 1 FROM notes WHERE name = 'veiled')
                 AND reason LIKE '/%';
             INSERT OR IGNORE INTO notes (name, value) VALUES ('veiled', 'true');",
        )
        .map_err(sql)?;
        let checks = {
            let mut st = conn
                .prepare("SELECT version_id, at, problem FROM checks")
                .map_err(sql)?;
            let rows = st
                .query_map([], |r| {
                    let check = Check {
                        at: r.get::<_, i64>(1)? as u64,
                        problem: r.get(2)?,
                    };
                    Ok((id(r.get(0)?), check))
                })
                .map_err(sql)?;
            let all = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(sql)?;
            all.into_iter().filter_map(|(v, c)| Some((v?, c))).collect()
        };
        Ok(Self {
            conn,
            checks,
            // Never the same count again after a restart.
            changes: crate::events::Changes {
                count: now() as u64 * 1_000_000,
                bell: Default::default(),
            },
        })
    }

    /// Keeps how the check of a version ended, instead of an earlier one.
    pub fn checked(&mut self, version: Id, problem: Option<String>) -> Sql<Check> {
        self.changes += 1;
        let check = Check {
            at: now() as u64,
            problem,
        };
        self.conn
            .execute(
                "INSERT OR REPLACE INTO checks (version_id, at, problem) VALUES (?1, ?2, ?3)",
                params![version.0.as_slice(), check.at as i64, check.problem],
            )
            .map_err(sql)?;
        self.checks.insert(version, check.clone());
        Ok(check)
    }

    pub fn check_of(&self, version: Id) -> Option<&Check> {
        self.checks.get(&version)
    }

    pub fn note(&self, name: &str) -> Sql<Value> {
        let text: Option<String> = self
            .conn
            .query_row("SELECT value FROM notes WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .optional()
            .map_err(sql)?;
        Ok(text
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(Value::Null))
    }

    pub fn set_note(&mut self, name: &str, value: &Value) -> Sql<()> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO notes (name, value) VALUES (?1, ?2)",
                params![name, value.to_string()],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// After a restart: every job that was moving reconciles first.
    pub fn after_restart(&mut self) -> Sql<usize> {
        self.changes += 1;
        let marks = RESUMABLE
            .iter()
            .map(|s| format!("'{s}'"))
            .collect::<Vec<_>>()
            .join(",");
        self.conn
            .execute(
                &format!("UPDATE jobs SET state = 'reconciling', reason = '', updated_at = ?1 WHERE state IN ({marks})"),
                params![now()],
            )
            .map_err(sql)
    }

    /// Paths and names stand sealed in the journal: the [`Meta`] of a job,
    /// or a request.
    pub fn seal<T: Serialize>(key: &Identity, what: &T) -> Vec<u8> {
        let json = serde_json::to_vec(what).expect("it serializes");
        crypto::seal(&json, &[&key.recipient()])
    }

    /// As [`Self::unseal`], for a record that lists many files.
    pub(crate) fn unseal_large<T: DeserializeOwned>(key: &Identity, sealed: &[u8]) -> Sql<T> {
        let json = crypto::open(sealed, &[key], 1 << 30).map_err(|e| e.message)?;
        serde_json::from_slice(&json).map_err(|e| format!("the record: {e}"))
    }

    pub fn unseal<T: DeserializeOwned>(key: &Identity, sealed: &[u8]) -> Sql<T> {
        let json = crypto::open(sealed, &[key], 1 << 20).map_err(|e| e.message)?;
        serde_json::from_slice(&json).map_err(|e| format!("job metadata: {e}"))
    }

    pub fn add_batch(&mut self, request: &[u8]) -> Sql<i64> {
        self.conn
            .execute("INSERT INTO batches (request) VALUES (?1)", [request])
            .map_err(sql)?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn end_batch(&mut self, id: i64) -> Sql<()> {
        self.conn
            .execute("DELETE FROM batches WHERE id = ?1", [id])
            .map_err(sql)?;
        Ok(())
    }

    pub fn batches(&self) -> Sql<Vec<(i64, Vec<u8>)>> {
        let mut st = self
            .conn
            .prepare("SELECT id, request FROM batches ORDER BY id")
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql)
    }

    /// Queues uploads, each its sealed metadata and size, and ends the
    /// request that they come from: all of it or nothing.
    pub fn add_uploads(&mut self, list: &[(Vec<u8>, u64)], batch: Option<i64>) -> Sql<Vec<i64>> {
        self.changes += 1;
        let t = now();
        let tx = self.conn.transaction().map_err(sql)?;
        let mut ids = Vec::with_capacity(list.len());
        for (meta, size) in list {
            tx.prepare_cached(
                "INSERT INTO jobs (operation_id, direction, state, meta, size, created_at, updated_at) \
                 VALUES (?1, 'upload', 'queued', ?2, ?3, ?4, ?4)",
            )
            .and_then(|mut st| {
                st.insert(params![Id::random().0.as_slice(), meta, *size as i64, t])
            })
            .map(|id| ids.push(id))
            .map_err(sql)?;
        }
        tx.execute("DELETE FROM batches WHERE id = ?1", [batch])
            .map_err(sql)?;
        tx.commit().map_err(sql)?;
        Ok(ids)
    }

    /// Queues downloads of pinned versions: all of them or none.
    pub fn add_downloads(&mut self, list: &[NewDownload]) -> Sql<Vec<i64>> {
        self.changes += 1;
        let t = now();
        let tx = self.conn.transaction().map_err(sql)?;
        let mut ids = Vec::new();
        {
            let mut job = tx
                .prepare_cached(
                    "INSERT INTO jobs (operation_id, direction, state, meta, size, version_id, \
                     manifest_digest, created_at, updated_at) \
                     VALUES (?1, 'download', 'queued', ?2, ?3, ?4, ?5, ?6, ?6)",
                )
                .map_err(sql)?;
            let mut segment = tx
                .prepare_cached(
                    "INSERT INTO segments (job, idx, plain_len, plain_digest) \
                     VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(sql)?;
            for d in list {
                let id = job
                    .insert(params![
                        Id::random().0.as_slice(),
                        d.meta,
                        d.size as i64,
                        d.version.0.as_slice(),
                        d.manifest.0.as_slice(),
                        t
                    ])
                    .map_err(sql)?;
                for (i, (len, digest)) in d.plain.iter().enumerate() {
                    segment
                        .execute(params![id, i as i64, *len as i64, digest.0.as_slice()])
                        .map_err(sql)?;
                }
                ids.push(id);
            }
        }
        tx.commit().map_err(sql)?;
        Ok(ids)
    }

    /// Records a downloaded range as durable, after its bytes were synced.
    pub fn durable(&mut self, job: i64, idx: u64) -> Sql<()> {
        self.changes += 1;
        self.conn
            .execute(
                "UPDATE segments SET confirmed = 1 WHERE job = ?1 AND idx = ?2",
                params![job, idx as i64],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Forgets a range whose bytes did not verify.
    pub fn not_durable(&mut self, job: i64, idx: u64) -> Sql<()> {
        self.changes += 1;
        self.conn
            .execute(
                "UPDATE segments SET confirmed = 0 WHERE job = ?1 AND idx = ?2",
                params![job, idx as i64],
            )
            .map_err(sql)?;
        Ok(())
    }

    fn job_of(r: &rusqlite::Row) -> rusqlite::Result<Job> {
        Ok(Job {
            id: r.get(0)?,
            operation_id: id(r.get(1)?).unwrap_or_default(),
            direction: r.get(2)?,
            state: r.get(3)?,
            reason: r.get(4)?,
            meta: r.get(5)?,
            size: r.get::<_, i64>(6)? as u64,
            version_id: id(r.get(7)?),
            session_id: id(r.get(8)?),
            manifest_digest: digest(r.get(9)?),
            revision: r.get::<_, Option<i64>>(10)?.map(|v| v as u64),
            segments_sent: r.get::<_, i64>(11)? as u64,
            priority: r.get(12)?,
            commit_sent: r.get(13)?,
            done: r.get::<_, i64>(14)? as u64,
            active_at: r.get::<_, i64>(15)? as u64,
            incident: r.get(16)?,
        })
    }

    const JOB_COLUMNS: &'static str = "id, operation_id, direction, state, reason, meta, size, \
        version_id, session_id, manifest_digest, revision, segments_sent, priority, commit_sent, \
        CASE WHEN state IN ('complete', 'canceled', 'failed') THEN done ELSE (SELECT \
        coalesce(sum(plain_len), 0) FROM segments WHERE job = jobs.id AND confirmed = 1) END, \
        coalesce(active_at, updated_at), incident";

    pub fn job(&self, job: i64) -> Sql<Option<Job>> {
        self.conn
            .query_row(
                &format!("SELECT {} FROM jobs WHERE id = ?1", Self::JOB_COLUMNS),
                params![job],
                Self::job_of,
            )
            .optional()
            .map_err(sql)
    }

    /// The jobs that have not ended, and the last `ended` of the others with
    /// a smaller number than `before`; by number.
    pub fn jobs(&self, ended: usize, before: Option<i64>) -> Sql<Vec<Job>> {
        let columns = Self::JOB_COLUMNS;
        let mut st = self
            .conn
            .prepare_cached(&format!(
                "SELECT * FROM (SELECT {columns} FROM jobs WHERE state NOT IN {TERMINAL_SQL} \
                 AND ?2 IS NULL UNION ALL SELECT * FROM (SELECT {columns} FROM jobs WHERE state \
                 IN {TERMINAL_SQL} AND (?2 IS NULL OR id < ?2) ORDER BY id DESC LIMIT ?1)) \
                 ORDER BY 1"
            ))
            .map_err(sql)?;
        let rows = st
            .query_map(params![ended as i64, before], Self::job_of)
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(sql)
    }

    /// How many jobs are in each state.
    pub fn counts(&self) -> Sql<Vec<(String, u64)>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT state, count(*) FROM jobs GROUP BY state")
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)))
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(sql)
    }

    /// Changes with every change of the journal, for clients that ask often.
    pub fn changes(&self) -> u64 {
        self.changes.count
    }

    /// Rings with every change of the journal.
    pub fn bell(&self) -> std::sync::Arc<crate::events::Bell> {
        self.changes.bell.clone()
    }

    /// The jobs in one of these states.
    pub fn in_states(&self, states: &[&str]) -> Sql<Vec<i64>> {
        self.ids(&format!(
            "SELECT id FROM jobs WHERE state IN ({}) ORDER BY id",
            quoted(states)
        ))
    }

    fn ids(&self, query: &str) -> Sql<Vec<i64>> {
        let mut st = self.conn.prepare_cached(query).map_err(sql)?;
        let rows = st.query_map([], |r| r.get(0)).map_err(sql)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(sql)
    }

    /// Removes ended jobs from the list: one, all, or those that ended long
    /// ago. A job with a partial file on the disk stays until that is gone.
    pub fn forget(&mut self, which: Forget) -> Sql<usize> {
        let (rule, value) = match which {
            Forget::One(id) => ("id = ?1", id),
            Forget::All => ("?1 = 0", 0),
            Forget::Old => ("updated_at < ?1", now() - KEEP_DAYS * 86400),
        };
        self.changes += 1;
        self.conn
            .execute(
                &format!(
                    "DELETE FROM jobs WHERE state IN {TERMINAL_SQL} AND partial = 0 AND {rule}"
                ),
                [value],
            )
            .map_err(sql)
    }

    /// Forgets everything: the vault that it was about removed this device.
    pub fn clear(&mut self) -> Sql<()> {
        self.changes += 1;
        self.checks.clear();
        self.conn
            .execute_batch(
                "BEGIN; DELETE FROM segments; DELETE FROM jobs; DELETE FROM fences; \
                 DELETE FROM checks; DELETE FROM previews_due; DELETE FROM batches; \
                 DELETE FROM notes WHERE name <> 'veiled'; COMMIT;",
            )
            .map_err(sql)
    }

    /// Adds to what the list says went wrong with a job on the way.
    pub fn add_incident(&mut self, job: i64, what: &str) -> Sql<()> {
        self.changes += 1;
        self.conn
            .execute(
                "UPDATE jobs SET incident = CASE incident WHEN '' THEN ?2 ELSE \
                 incident || '; ' || ?2 END WHERE id = ?1 AND instr(incident, ?2) = 0 \
                 AND length(incident) < 1000",
                params![job, what],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// The upload session of a canceled job, until the service ended it.
    pub fn add_fence(&mut self, session: Id, operation: Id) -> Sql<()> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO fences VALUES (?1, ?2)",
                params![session.0.as_slice(), operation.0.as_slice()],
            )
            .map_err(sql)?;
        Ok(())
    }

    pub fn end_fence(&mut self, session: Id) -> Sql<()> {
        self.conn
            .execute(
                "DELETE FROM fences WHERE session_id = ?1",
                [session.0.as_slice()],
            )
            .map_err(sql)?;
        Ok(())
    }

    pub fn fences(&self) -> Sql<Vec<(Id, Id)>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT session_id, operation_id FROM fences")
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| Ok((id(r.get(0)?), id(r.get(1)?))))
            .map_err(sql)?;
        let all = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(sql)?;
        Ok(all
            .into_iter()
            .filter_map(|(s, o)| Some((s?, o?)))
            .collect())
    }

    /// Remembers whether decrypted bytes of a download are in a partial file.
    pub fn set_partial(&mut self, job: i64, there: bool) -> Sql<()> {
        self.conn
            .execute(
                "UPDATE jobs SET partial = ?2 WHERE id = ?1",
                params![job, there],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Every download whose partial file may be there.
    pub fn partials(&self) -> Sql<Vec<i64>> {
        self.ids("SELECT id FROM jobs WHERE partial = 1")
    }

    /// The ended downloads whose partial file may still be there.
    pub fn leftovers(&self) -> Sql<Vec<i64>> {
        self.ids(&format!(
            "SELECT id FROM jobs WHERE partial = 1 AND state IN {TERMINAL_SQL}"
        ))
    }

    /// Records that the step that cannot be taken back comes now. False when
    /// the job was canceled or locked before it.
    pub fn commit_now(&mut self, job: i64) -> Sql<bool> {
        self.changes += 1;
        let n = self
            .conn
            .execute(
                "UPDATE jobs SET commit_sent = 1 WHERE id = ?1 AND state = 'publishing'",
                [job],
            )
            .map_err(sql)?;
        Ok(n == 1)
    }

    /// The jobs that can run, in the order in which they get their turn: by
    /// priority, then the ones that started, then the oldest.
    pub fn runnable(&self) -> Sql<Vec<(i64, i64)>> {
        let mut st = self
            .conn
            .prepare(
                "SELECT id, priority FROM jobs WHERE state IN ('queued', 'preparing', \
                 'transferring', 'reconciling', 'publishing', 'waitingForNetwork') ORDER BY \
                 priority DESC, CASE state WHEN 'queued' THEN 1 ELSE 0 END, id",
            )
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(sql)
    }

    /// Changes the priority of a job that has not ended.
    pub fn set_priority(&mut self, job: i64, priority: i64) -> Sql<bool> {
        self.changes += 1;
        let n = self
            .conn
            .execute(
                "UPDATE jobs SET priority = ?2 WHERE id = ?1 AND state NOT IN \
                 ('complete', 'canceled', 'failed')",
                params![job, priority],
            )
            .map_err(sql)?;
        Ok(n == 1)
    }

    /// Records a state; the interface sees it only after this.
    pub fn set_state(&mut self, job: i64, state: &str, reason: &str) -> Sql<()> {
        self.changes += 1;
        self.conn
            .execute(
                "UPDATE jobs SET state = ?2, reason = ?3, updated_at = ?4 WHERE id = ?1",
                params![job, state, reason, now()],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Changes the state only when the job is in one of `from`.
    pub fn transition(&mut self, job: i64, from: &[&str], to: &str, reason: &str) -> Sql<bool> {
        self.changes += 1;
        let list = from
            .iter()
            .map(|s| format!("'{s}'"))
            .collect::<Vec<_>>()
            .join(",");
        let n = self
            .conn
            .execute(
                &format!("UPDATE jobs SET state = ?2, reason = ?3, updated_at = ?4 WHERE id = ?1 AND state IN ({list})"),
                params![job, to, reason, now()],
            )
            .map_err(sql)?;
        Ok(n == 1)
    }

    pub fn set_prepared(
        &mut self,
        job: i64,
        version: Id,
        session: Id,
        plain_lens: &[u64],
    ) -> Sql<()> {
        self.changes += 1;
        let tx = self.conn.transaction().map_err(sql)?;
        tx.execute(
            "UPDATE jobs SET version_id = ?2, session_id = ?3, updated_at = ?4, active_at = ?4 \
             WHERE id = ?1",
            params![job, version.0.as_slice(), session.0.as_slice(), now()],
        )
        .map_err(sql)?;
        for (i, len) in plain_lens.iter().enumerate() {
            tx.execute(
                "INSERT OR IGNORE INTO segments (job, idx, plain_len) VALUES (?1, ?2, ?3)",
                params![job, i as i64, *len as i64],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }

    pub fn segments(&self, job: i64) -> Sql<Vec<Segment>> {
        let mut st = self
            .conn
            .prepare(
                "SELECT idx, plain_len, plain_digest, attempt_id, object_id, cipher_len, \
                 cipher_digest, confirmed FROM segments WHERE job = ?1 ORDER BY idx",
            )
            .map_err(sql)?;
        let rows = st
            .query_map(params![job], |r| {
                Ok(Segment {
                    idx: r.get::<_, i64>(0)? as u64,
                    plain_len: r.get::<_, i64>(1)? as u64,
                    plain_digest: digest(r.get(2)?),
                    attempt_id: id(r.get(3)?),
                    object_id: id(r.get(4)?),
                    cipher_len: r.get::<_, Option<i64>>(5)?.map(|v| v as u64),
                    cipher_digest: digest(r.get(6)?),
                    confirmed: r.get::<_, i64>(7)? != 0,
                })
            })
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(sql)
    }

    /// Records a new attempt before its bytes leave, so that a lost reply
    /// is resolved by its object identity.
    pub fn record_attempt(
        &mut self,
        job: i64,
        idx: u64,
        plain_digest: &Digest,
        attempt: Id,
        object: Id,
    ) -> Sql<()> {
        self.changes += 1;
        let tx = self.conn.transaction().map_err(sql)?;
        tx.execute(
            "UPDATE segments SET plain_digest = ?3, attempt_id = ?4, object_id = ?5, \
             cipher_len = NULL, cipher_digest = NULL WHERE job = ?1 AND idx = ?2 AND confirmed = 0",
            params![
                job,
                idx as i64,
                plain_digest.0.as_slice(),
                attempt.0.as_slice(),
                object.0.as_slice()
            ],
        )
        .map_err(sql)?;
        tx.execute(
            "UPDATE jobs SET segments_sent = segments_sent + 1 WHERE id = ?1",
            params![job],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)
    }

    /// Records the receipt of a segment.
    pub fn confirm(
        &mut self,
        job: i64,
        idx: u64,
        object: Id,
        len: u64,
        digest: &Digest,
    ) -> Sql<()> {
        self.changes += 1;
        self.conn
            .execute(
                "UPDATE jobs SET active_at = ?2 WHERE id = ?1",
                params![job, now()],
            )
            .map_err(sql)?;
        self.conn
            .execute(
                "UPDATE segments SET confirmed = 1, cipher_len = ?4, cipher_digest = ?5 \
                 WHERE job = ?1 AND idx = ?2 AND object_id = ?3",
                params![
                    job,
                    idx as i64,
                    object.0.as_slice(),
                    len as i64,
                    digest.0.as_slice()
                ],
            )
            .map_err(sql)?;
        Ok(())
    }

    pub fn set_manifest(&mut self, job: i64, digest: &Digest) -> Sql<()> {
        self.changes += 1;
        self.conn
            .execute(
                "UPDATE jobs SET manifest_digest = ?2, updated_at = ?3 WHERE id = ?1",
                params![job, digest.0.as_slice(), now()],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Completes a job; the previews of an upload are due from then on.
    pub fn complete(&mut self, job: i64, revision: u64) -> Sql<()> {
        self.changes += 1;
        let tx = self.conn.transaction().map_err(sql)?;
        tx.execute(
            "INSERT OR IGNORE INTO previews_due (job, manifest_digest, meta, tries) \
             SELECT id, manifest_digest, meta, 0 FROM jobs \
             WHERE id = ?1 AND direction = 'upload' AND manifest_digest IS NOT NULL",
            [job],
        )
        .map_err(sql)?;
        tx.execute(
                "UPDATE jobs SET state = 'complete', reason = '', revision = ?2, updated_at = ?3 WHERE id = ?1",
                params![job, revision as i64, now()],
            )
            .map_err(sql)?;
        tx.commit().map_err(sql)
    }

    /// The oldest upload whose previews are due: its job, its manifest and
    /// its sealed metadata.
    pub fn previews_due(&self) -> Sql<Option<(i64, Digest, Vec<u8>)>> {
        self.conn
            .query_row(
                "SELECT job, manifest_digest, meta FROM previews_due ORDER BY tries, job LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get::<_, Vec<u8>>(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(sql)?
            .map(|(job, digest, meta)| {
                let digest = digest.try_into().map_err(|_| "a digest in the journal")?;
                Ok((job, Digest(digest), meta))
            })
            .transpose()
    }

    /// Ends the work on due previews: they are done, or this try failed. The
    /// last of `PREVIEW_TRIES` gives up.
    pub fn previews_tried(&mut self, job: i64, done: bool) -> Sql<()> {
        let tx = self.conn.transaction().map_err(sql)?;
        tx.execute(
            "UPDATE previews_due SET tries = tries + 1 WHERE job = ?1",
            [job],
        )
        .map_err(sql)?;
        tx.execute(
            "DELETE FROM previews_due WHERE job = ?1 AND (?2 OR tries >= ?3)",
            params![job, done, PREVIEW_TRIES],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)
    }

    /// Keeps what became known about a job while it runs.
    pub fn set_meta(&mut self, job: i64, sealed_meta: &[u8]) -> Sql<()> {
        self.changes += 1;
        self.conn
            .execute(
                "UPDATE jobs SET meta = ?2, updated_at = ?3 WHERE id = ?1",
                params![job, sealed_meta, now()],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Gives a job that waits for the person another place, and lets it go
    /// on.
    pub fn redirect(&mut self, job: i64, sealed_meta: &[u8]) -> Sql<bool> {
        self.changes += 1;
        let n = self
            .conn
            .execute(
                "UPDATE jobs SET meta = ?2, state = 'reconciling', reason = '', updated_at = ?3 \
                 WHERE id = ?1 AND state = 'blocked'",
                params![job, sealed_meta, now()],
            )
            .map_err(sql)?;
        Ok(n > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A journal of the version before `commit_sent`, `partial` and `done`.
    #[test]
    fn a_journal_of_an_older_version_goes_on() {
        let dir = std::env::temp_dir().join(format!("drive-journal-{}", Id::random()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("journal.sqlite");
        let old = Connection::open(&file).unwrap();
        old.execute_batch(
            "CREATE TABLE jobs (id INTEGER PRIMARY KEY, operation_id BLOB NOT NULL UNIQUE,
                direction TEXT NOT NULL, state TEXT NOT NULL, reason TEXT NOT NULL DEFAULT '',
                meta BLOB NOT NULL, size INTEGER NOT NULL, version_id BLOB, session_id BLOB,
                manifest_digest BLOB, revision INTEGER, segments_sent INTEGER NOT NULL DEFAULT 0,
                priority INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL);
             CREATE TABLE segments (job INTEGER NOT NULL REFERENCES jobs(id), idx INTEGER NOT NULL,
                plain_len INTEGER NOT NULL, plain_digest BLOB, attempt_id BLOB, object_id BLOB,
                cipher_len INTEGER, cipher_digest BLOB, confirmed INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (job, idx));
             INSERT INTO jobs (id, operation_id, direction, state, meta, size, manifest_digest,
                created_at, updated_at) VALUES
                (1, randomblob(16), 'upload', 'complete', x'', 30, randomblob(32), 1, 4000000000),
                (2, randomblob(16), 'upload', 'blocked', x'', 30, randomblob(32), 1, 1),
                (3, randomblob(16), 'download', 'paused', x'', 30, randomblob(32), 1, 1),
                (4, randomblob(16), 'download', 'failed', x'', 30, randomblob(32), 1, 4000000000);
             INSERT INTO segments (job, idx, plain_len, confirmed) SELECT id, i, 10, i < 2
                FROM jobs, (SELECT 0 AS i UNION SELECT 1 UNION SELECT 2);",
        )
        .unwrap();
        drop(old);
        for _ in 0..2 {
            let j = Journal::open(&file).unwrap();
            let jobs = j.jobs(10, None).unwrap();
            let facts: Vec<_> = jobs.iter().map(|j| (j.id, j.commit_sent, j.done)).collect();
            // The outcome of a commit is not known, so the history is asked.
            assert_eq!(
                facts,
                [(1, true, 30), (2, true, 20), (3, false, 20), (4, false, 20)]
            );
            assert_eq!(j.segments(1).unwrap().len(), 0);
            assert_eq!(j.segments(3).unwrap().len(), 3);
            assert_eq!(j.leftovers().unwrap(), [4]);
            // The rest of an upload counts from its last change.
            assert_eq!(jobs[1].active_at, 1);
            assert!(jobs.iter().all(|j| j.incident.is_empty()));
        }
        // A job that ends now keeps its sum and no segments.
        let mut j = Journal::open(&file).unwrap();
        assert!(j.transition(3, &["paused"], "canceled", "").unwrap());
        assert_eq!(j.job(3).unwrap().unwrap().done, 20);
        assert_eq!(j.segments(3).unwrap().len(), 0);
        // What may have left a partial file stays until that is gone.
        assert_eq!(j.forget(Forget::All).unwrap(), 1);
        j.set_partial(3, false).unwrap();
        assert_eq!(j.forget(Forget::One(3)).unwrap(), 1);
        let meta = r#"{"source":"/a","dest":"/","name":"a","fingerprint":{"dev":1,"ino":1,"size":1,"mtime_ns":1,"ctime_ns":1}}"#;
        assert_eq!(serde_json::from_str::<Meta>(meta).unwrap().folder, None);
        drop(j);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Some journals have `active_at` without a default, so that every new
    /// job starts without a value there.
    #[test]
    fn a_journal_whose_jobs_have_no_time_of_work_goes_on() {
        let dir = std::env::temp_dir().join(format!("drive-journal-{}", Id::random()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("journal.sqlite");
        drop(Journal::open(&file).unwrap());
        let old = Connection::open(&file).unwrap();
        old.execute_batch(
            "ALTER TABLE jobs DROP COLUMN active_at; ALTER TABLE jobs ADD COLUMN active_at INTEGER;",
        )
        .unwrap();
        drop(old);
        let mut j = Journal::open(&file).unwrap();
        let ids = j.add_uploads(&[(b"{}".to_vec(), 5)], None).unwrap();
        let empty: bool = j
            .conn
            .query_row("SELECT active_at IS NULL FROM jobs", [], |r| r.get(0))
            .unwrap();
        assert!(empty, "the journal is not the one that this test is about");
        let job = j.job(ids[0]).unwrap().unwrap();
        assert_eq!((job.state.as_str(), job.size), ("queued", 5));
        assert!(job.active_at > 0);
        assert_eq!(j.jobs(10, None).unwrap().len(), 1);
        drop(j);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_reason_holds_no_name() {
        let meta: Meta = serde_json::from_value(serde_json::json!({
            "source": "/home/me/tax/secret.pdf", "dest": "/Tax papers", "name": "secret.pdf",
            "fingerprint": Fingerprint::default()}))
        .unwrap();
        for (why, kind) in [
            (
                "missing destination: /Tax papers is gone",
                "missing destination",
            ),
            (
                "denied permission: /home/me/tax/secret.pdf: no",
                "denied permission",
            ),
            ("name collision: secret.pdf is a folder", "name collision"),
            ("/Tax papers is odd", ""),
            ("a segment has no receipt", "a segment has no receipt"),
        ] {
            let kept = meta.veil(why);
            assert!(!kept.contains("Tax") && !kept.contains("secret"), "{kept}");
            assert_eq!((meta.unveil(&kept).as_str(), kind_of(&kept)), (why, kind));
        }

        // The rows of an earlier version lose their names, once.
        let dir = std::env::temp_dir().join(format!("drive-journal-{}", Id::random()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("journal.sqlite");
        drop(Journal::open(&file).unwrap());
        let old = Connection::open(&file).unwrap();
        old.execute_batch(
            "DELETE FROM notes WHERE name = 'veiled';
             INSERT INTO jobs (operation_id, direction, state, reason, meta, size, created_at,
                updated_at) VALUES
                (randomblob(16), 'upload', 'blocked', 'missing destination: /Tax is gone', x'',
                    1, 1, 1),
                (randomblob(16), 'upload', 'blocked', '/Tax is not a folder', x'', 1, 1, 1),
                (randomblob(16), 'upload', 'paused', 'paused by the user', x'', 1, 1, 1);",
        )
        .unwrap();
        drop(old);
        let mut j = Journal::open(&file).unwrap();
        let reasons = |j: &Journal| -> Vec<String> {
            j.jobs(10, None)
                .unwrap()
                .into_iter()
                .map(|j| j.reason)
                .collect()
        };
        let clean = [
            "missing destination",
            "missing destination",
            "paused by the user",
        ];
        assert_eq!(reasons(&j), clean);
        assert!(j
            .transition(3, &["paused"], "blocked", "full disk: \u{1}d\u{1}")
            .unwrap());
        drop(j);
        let j = Journal::open(&file).unwrap();
        assert_eq!(reasons(&j)[2], "full disk: \u{1}d\u{1}");
        drop(j);
        for name in ["journal.sqlite", "journal.sqlite-wal"] {
            let raw = std::fs::read(dir.join(name)).unwrap_or_default();
            assert!(!raw.windows(4).any(|w| w == b"/Tax"), "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_of_downloads_is_noted_whole_or_not_at_all() {
        let dir = std::env::temp_dir().join(format!("drive-journal-{}", Id::random()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut j = Journal::open(&dir.join("journal.sqlite")).unwrap();
        let one = |len| NewDownload {
            meta: Vec::new(),
            size: 1,
            version: Id::random(),
            manifest: Digest([0; 32]),
            plain: vec![(len, Digest([0; 32]))],
        };
        j.conn
            .execute_batch(
                "CREATE TRIGGER full BEFORE INSERT ON segments WHEN NEW.plain_len = 7
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
            )
            .unwrap();
        assert!(j.add_downloads(&[one(1), one(7)]).is_err());
        assert!(j.jobs(10, None).unwrap().is_empty());
        assert_eq!(j.add_downloads(&[one(1), one(1)]).unwrap().len(), 2);
        drop(j);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The metadata of a job from before the choice for taken names.
    #[test]
    fn an_older_job_still_makes_a_new_version() {
        let old = r#"{"source": "/a", "dest": "/", "name": "a",
            "fingerprint": {"dev": 1, "ino": 2, "size": 3, "mtime_ns": 4, "ctime_ns": 5}}"#;
        let meta: Meta = serde_json::from_str(old).unwrap();
        assert_eq!(meta.collision, Collision::Version);
        assert_eq!((meta.revision, meta.folder), (0, None));
    }
}
