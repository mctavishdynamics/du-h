//! What was written into the mount and is not in the vault yet: one sealed
//! file for each, and a sealed row that says where it belongs. The rows and
//! the files survive a crash and a lock.

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::seal::Sealer;

/// Where the contents of a staging file belong.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Row {
    pub key: [u8; 32],
    /// The file of the vault that gets this as its new version.
    pub node: Option<String>,
    pub folder: String,
    pub name: String,
    pub mtime_ns: i64,
    /// The head that this device knew when the file was opened.
    pub started: u64,
    /// The upload that carries it.
    pub tag: Option<String>,
    /// The file goes on in another staging file; this one is only kept until
    /// its upload ended.
    #[serde(default)]
    pub left: bool,
}

pub struct Staging {
    conn: Connection,
    sealer: Sealer,
    dir: PathBuf,
}

impl Staging {
    pub fn open(dir: &Path, key: &[u8; 32]) -> Result<Self, String> {
        use std::os::unix::fs::DirBuilderExt;
        let files = dir.join("staging");
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&files)
            .map_err(|e| format!("{}: {e}", files.display()))?;
        let sql = |e: rusqlite::Error| format!("the list of staging files: {e}");
        let conn = Connection::open(dir.join("staging.sqlite")).map_err(sql)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS staged (id TEXT PRIMARY KEY, row BLOB NOT NULL);",
        )
        .map_err(sql)?;
        Ok(Self {
            conn,
            sealer: Sealer::new(key),
            dir: files,
        })
    }

    pub fn path(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    pub fn put(&self, id: &str, row: &Row) -> std::io::Result<()> {
        let sealed = self.sealer.seal(&format!("staged {id}"), row);
        self.conn
            .execute(
                "INSERT INTO staged (id, row) VALUES (?1, ?2)
                 ON CONFLICT (id) DO UPDATE SET row = excluded.row",
                params![id, sealed],
            )
            .map(|_| ())
            .map_err(failed)
    }

    /// The file goes first: a row without a file is dropped at the next open.
    pub fn remove(&self, id: &str) {
        let _ = std::fs::remove_file(self.path(id));
        let _ = self.conn.execute("DELETE FROM staged WHERE id = ?1", [id]);
    }

    /// What an earlier process left. A file without a row was never written
    /// to and goes; a row that does not open stays and is reported.
    pub fn all(&self) -> Result<Vec<(String, Row)>, String> {
        let sql = |e: rusqlite::Error| format!("the list of staging files: {e}");
        let mut st = self
            .conn
            .prepare("SELECT id, row FROM staged ORDER BY rowid")
            .map_err(sql)?;
        let rows: Vec<(String, Vec<u8>)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .and_then(|r| r.collect())
            .map_err(sql)?;
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = e.file_name();
            if !rows.iter().any(|(id, _)| name == id.as_str()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let mut out = Vec::new();
        for (id, sealed) in rows {
            if !self.path(&id).exists() {
                self.remove(&id);
                continue;
            }
            match self.sealer.open(&format!("staged {id}"), &sealed) {
                Some(row) => out.push((id, row)),
                None => eprintln!("the staging file {id} belongs to other keys; it stays"),
            }
        }
        Ok(out)
    }
}

/// A full disk keeps its own error, so that the writer hears of it.
fn failed(e: rusqlite::Error) -> std::io::Error {
    match e.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DiskFull) => std::io::Error::from_raw_os_error(libc::ENOSPC),
        _ => std::io::Error::other(e.to_string()),
    }
}
