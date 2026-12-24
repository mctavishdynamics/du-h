//! The transfer journal: the durable checkpoint of the daemon and its
//! authority for what it has done. SQLite in WAL mode with full
//! synchronization and one writer. Source paths, names and other local
//! metadata are encrypted with the journal key from the keystore. The
//! journal never holds a private key, a recovery kit or a grant URL.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use drive_archive::crypto::{self, Identity};
use drive_archive::{Digest, Id};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// The oldest SQLite that the journal accepts.
pub const MINIMUM_SQLITE: (u32, u32, u32) = (3, 51, 3);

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
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    active_at INTEGER,
    incident TEXT NOT NULL DEFAULT ''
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
";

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
    /// For an upload, what the destination holds when it publishes. Jobs of
    /// older versions have none and take the destination as it is then.
    #[serde(default)]
    pub expects: Option<Expects>,
    /// For an upload, the names of the same source folder that fold like
    /// this one and may stand beside it.
    #[serde(default)]
    pub alike: Vec<String>,
    /// For a download, why its written name differs from the vault name.
    #[serde(default)]
    pub mapped: Option<String>,
    /// For a download into another folder than at first, the partial file
    /// whose ranges it takes over.
    #[serde(default)]
    pub moved_from: Option<String>,
}

/// The destination precondition of an upload.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Expects {
    /// The vault was out of reach when the job was queued; the first
    /// preparation looks.
    Unseen,
    /// No file of this name.
    Nothing,
    /// A file whose current version is this one, which the upload follows.
    Version(String),
    /// The user keeps both: the name, or a numbered form of this original
    /// name when it is taken.
    Beside(String),
}

/// The identity of a source file as Linux gives it.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Fingerprint {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_ns: i64,
    pub ctime_ns: i64,
}

impl Fingerprint {
    pub fn of(path: &Path) -> std::io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(path)?;
        Ok(Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.size(),
            mtime_ns: m.mtime() * 1_000_000_000 + m.mtime_nsec(),
            ctime_ns: m.ctime() * 1_000_000_000 + m.ctime_nsec(),
        })
    }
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
    /// The last time that the service heard of the session of an upload.
    pub active_at: i64,
    /// What went wrong on the way without ending the job.
    pub incident: String,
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

pub struct Journal {
    conn: Connection,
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
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("{}: {e}", path.display()))?;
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
        // Journals of older versions lack these columns.
        for (name, kind) in [
            ("priority", "INTEGER NOT NULL DEFAULT 0"),
            ("active_at", "INTEGER"),
            ("incident", "TEXT NOT NULL DEFAULT ''"),
        ] {
            let known: bool = conn
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM pragma_table_info('jobs') WHERE name = ?1)",
                    [name],
                    |r| r.get(0),
                )
                .map_err(sql)?;
            if !known {
                conn.execute_batch(&format!("ALTER TABLE jobs ADD COLUMN {name} {kind}"))
                    .map_err(sql)?;
            }
        }
        Ok(Self { conn })
    }

    /// After a restart: every job that was moving reconciles first.
    pub fn after_restart(&mut self) -> Sql<usize> {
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

    pub fn seal_meta(key: &Identity, meta: &Meta) -> Vec<u8> {
        let json = serde_json::to_vec(meta).expect("meta serializes");
        crypto::seal(&json, &[&key.recipient()])
    }

    pub fn open_meta(key: &Identity, sealed: &[u8]) -> Sql<Meta> {
        let json = crypto::open(sealed, &[key], 1 << 20).map_err(|e| e.message)?;
        serde_json::from_slice(&json).map_err(|e| format!("job metadata: {e}"))
    }

    pub fn add_upload(&mut self, operation: Id, sealed_meta: &[u8], size: u64) -> Sql<i64> {
        let t = now();
        self.conn
            .execute(
                "INSERT INTO jobs (operation_id, direction, state, meta, size, created_at, updated_at) \
                 VALUES (?1, 'upload', 'queued', ?2, ?3, ?4, ?4)",
                params![operation.0.as_slice(), sealed_meta, size as i64, t],
            )
            .map_err(sql)?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Queues a download of a pinned version.
    pub fn add_download(
        &mut self,
        operation: Id,
        sealed_meta: &[u8],
        size: u64,
        version: Id,
        manifest: &Digest,
        plain: &[(u64, Digest)],
    ) -> Sql<i64> {
        let t = now();
        let tx = self.conn.transaction().map_err(sql)?;
        tx.execute(
            "INSERT INTO jobs (operation_id, direction, state, meta, size, version_id, manifest_digest, \
             created_at, updated_at) VALUES (?1, 'download', 'queued', ?2, ?3, ?4, ?5, ?6, ?6)",
            params![operation.0.as_slice(), sealed_meta, size as i64, version.0.as_slice(), manifest.0.as_slice(), t],
        )
        .map_err(sql)?;
        let job = tx.last_insert_rowid();
        for (i, (len, digest)) in plain.iter().enumerate() {
            tx.execute(
                "INSERT INTO segments (job, idx, plain_len, plain_digest) VALUES (?1, ?2, ?3, ?4)",
                params![job, i as i64, *len as i64, digest.0.as_slice()],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        Ok(job)
    }

    /// Records a downloaded range as durable, after its bytes were synced.
    pub fn durable(&mut self, job: i64, idx: u64) -> Sql<()> {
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
            active_at: r.get(13)?,
            incident: r.get(14)?,
        })
    }

    const JOB_COLUMNS: &'static str = "id, operation_id, direction, state, reason, meta, size, \
        version_id, session_id, manifest_digest, revision, segments_sent, priority, \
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

    pub fn jobs(&self) -> Sql<Vec<Job>> {
        let mut st = self
            .conn
            .prepare(&format!(
                "SELECT {} FROM jobs ORDER BY id",
                Self::JOB_COLUMNS
            ))
            .map_err(sql)?;
        let rows = st.query_map([], Self::job_of).map_err(sql)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(sql)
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
        let tx = self.conn.transaction().map_err(sql)?;
        tx.execute(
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
        tx.execute(
            "UPDATE jobs SET active_at = ?2 WHERE id = ?1",
            params![job, now()],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)
    }

    /// Replaces the sealed metadata of a job.
    pub fn set_meta(&mut self, job: i64, sealed: &[u8]) -> Sql<()> {
        self.conn
            .execute(
                "UPDATE jobs SET meta = ?2, updated_at = ?3 WHERE id = ?1",
                params![job, sealed, now()],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Takes a blocked job up again with changed metadata. False when it is
    /// not blocked any more.
    pub fn resolve(&mut self, job: i64, sealed: &[u8]) -> Sql<bool> {
        let n = self
            .conn
            .execute(
                "UPDATE jobs SET meta = ?2, state = 'reconciling', reason = '', updated_at = ?3 \
                 WHERE id = ?1 AND state = 'blocked'",
                params![job, sealed, now()],
            )
            .map_err(sql)?;
        Ok(n == 1)
    }

    /// Starts a blocked upload over from another state of its source: a new
    /// operation without a version, a session or a segment. False when it is
    /// not blocked any more.
    pub fn start_over(&mut self, job: i64, operation: Id, sealed: &[u8], size: u64) -> Sql<bool> {
        let tx = self.conn.transaction().map_err(sql)?;
        let n = tx
            .execute(
                "UPDATE jobs SET operation_id = ?2, meta = ?3, size = ?4, state = 'queued', \
                 reason = '', version_id = NULL, session_id = NULL, manifest_digest = NULL, \
                 segments_sent = 0, active_at = NULL, incident = '', updated_at = ?5 \
                 WHERE id = ?1 AND state = 'blocked' AND direction = 'upload'",
                params![job, operation.0.as_slice(), sealed, size as i64, now()],
            )
            .map_err(sql)?;
        if n == 1 {
            tx.execute("DELETE FROM segments WHERE job = ?1", params![job])
                .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        Ok(n == 1)
    }

    /// Forgets every job, when the vault itself left this computer.
    pub fn clear(&mut self) -> Sql<()> {
        self.conn
            .execute_batch("DELETE FROM segments; DELETE FROM jobs;")
            .map_err(sql)
    }

    /// Forgets the ranges of a download that was canceled.
    pub fn drop_ranges(&mut self, job: i64) -> Sql<()> {
        self.conn
            .execute("DELETE FROM segments WHERE job = ?1", params![job])
            .map_err(sql)?;
        Ok(())
    }

    /// The canceled downloads whose ranges, and so perhaps their partial
    /// files, are still there.
    pub fn canceled_with_ranges(&self) -> Sql<Vec<Job>> {
        let mut st = self
            .conn
            .prepare(&format!(
                "SELECT {} FROM jobs WHERE state = 'canceled' AND direction = 'download' \
                 AND EXISTS (SELECT 1 FROM segments WHERE job = jobs.id)",
                Self::JOB_COLUMNS
            ))
            .map_err(sql)?;
        let rows = st.query_map([], Self::job_of).map_err(sql)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(sql)
    }

    /// Keeps what went wrong beside the state of the job.
    pub fn set_incident(&mut self, job: i64, what: &str) -> Sql<()> {
        self.conn
            .execute(
                "UPDATE jobs SET incident = ?2 WHERE id = ?1",
                params![job, what],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// The commit of this manifest did not and cannot happen.
    pub fn clear_manifest(&mut self, job: i64) -> Sql<()> {
        self.conn
            .execute(
                "UPDATE jobs SET manifest_digest = NULL WHERE id = ?1 AND direction = 'upload'",
                params![job],
            )
            .map_err(sql)?;
        Ok(())
    }

    pub fn set_manifest(&mut self, job: i64, digest: &Digest) -> Sql<()> {
        self.conn
            .execute(
                "UPDATE jobs SET manifest_digest = ?2, updated_at = ?3 WHERE id = ?1",
                params![job, digest.0.as_slice(), now()],
            )
            .map_err(sql)?;
        Ok(())
    }

    pub fn complete(&mut self, job: i64, revision: u64) -> Sql<()> {
        self.conn
            .execute(
                "UPDATE jobs SET state = 'complete', reason = '', revision = ?2, updated_at = ?3 WHERE id = ?1",
                params![job, revision as i64, now()],
            )
            .map_err(sql)?;
        Ok(())
    }

    pub fn confirmed_bytes(&self, job: i64) -> Sql<u64> {
        self.conn
            .query_row(
                "SELECT coalesce(sum(plain_len), 0) FROM segments WHERE job = ?1 AND confirmed = 1",
                params![job],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v as u64)
            .map_err(sql)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The journal and the metadata of a version without a destination
    /// precondition open, and its jobs keep their meaning.
    #[test]
    fn an_older_journal_opens() {
        let dir = std::env::temp_dir().join(format!("drive-journal-{}", Id::random().hex()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("journal.sqlite");
        let key = Identity::generate();
        let old = br#"{"source":"/a","dest":"/","name":"a","fingerprint":{"dev":1,"ino":2,"size":3,"mtime_ns":4,"ctime_ns":5}}"#;
        let sealed = crypto::seal(old, &[&key.recipient()]);
        {
            let conn = Connection::open(&path).unwrap();
            let schema = SCHEMA
                .replace("    priority INTEGER NOT NULL DEFAULT 0,\n", "")
                .replace(
                    "updated_at INTEGER NOT NULL,\n    active_at INTEGER,\n    incident TEXT NOT NULL DEFAULT ''\n",
                    "updated_at INTEGER NOT NULL\n",
                );
            assert!(!schema.contains("incident") && !schema.contains("priority"));
            conn.execute_batch(&schema).unwrap();
            conn.execute(
                "INSERT INTO jobs (operation_id, direction, state, meta, size, created_at, updated_at) \
                 VALUES (?1, 'upload', 'paused', ?2, 3, 7, 9)",
                params![Id::random().0.as_slice(), sealed],
            )
            .unwrap();
        }
        let j = Journal::open(&path).unwrap();
        let job = &j.jobs().unwrap()[0];
        assert_eq!((job.priority, job.active_at), (0, 9));
        assert_eq!(job.incident, "");
        let meta = Journal::open_meta(&key, &job.meta).unwrap();
        assert_eq!(meta.expects, None);
        assert_eq!(meta.fingerprint.size, 3);
        drop(j);
        Journal::open(&path).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
