//! What both sides last agreed on, as sealed rows, in one small database for
//! each synchronization.

use std::collections::HashMap;
use std::path::Path;

use drive_archive::Id;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use super::local::Stat;
use crate::seal::Sealer;

/// One entry of the vault and its local copy, when they were the same.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub parent: String,
    pub name: String,
    pub dir: bool,
    pub version: Option<String>,
    /// The digest of the contents of a file.
    pub digest: Option<String>,
    pub stat: Stat,
}

/// An upload that is on its way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    pub path: String,
    /// The folder of the vault that gets it.
    pub parent: String,
    pub stat: Stat,
    /// The file and the version that it goes on top of.
    pub over: Option<(String, String)>,
    /// The revision that it was decided on.
    pub head: u64,
}

pub struct Base {
    conn: Connection,
    sealer: Sealer,
}

fn sql(e: rusqlite::Error) -> String {
    let code = e.sqlite_error().map_or(0, |c| c.extended_code);
    format!("the list of the synchronization: {e} ({code})")
}

impl Base {
    pub fn open(path: &Path, key: &[u8; 32]) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(sql)?;
        conn.busy_timeout(std::time::Duration::from_secs(10))
            .map_err(sql)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS entry (id TEXT PRIMARY KEY, row BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS sent (id TEXT PRIMARY KEY, row BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS fact (id TEXT PRIMARY KEY, row BLOB NOT NULL);",
        )
        .map_err(sql)?;
        Ok(Self {
            conn,
            sealer: Sealer::new(key),
        })
    }

    fn put<T: Serialize>(&self, table: &str, id: &str, what: &T) -> Result<(), String> {
        let row = self.sealer.seal(&format!("{table} {id}"), what);
        let q = format!(
            "INSERT INTO {table} (id, row) VALUES (?1, ?2)
             ON CONFLICT (id) DO UPDATE SET row = excluded.row"
        );
        let mut st = self.conn.prepare_cached(&q).map_err(sql)?;
        st.execute(params![id, row]).map(|_| ()).map_err(sql)
    }

    fn drop(&self, table: &str, id: &str) -> Result<(), String> {
        let q = format!("DELETE FROM {table} WHERE id = ?1");
        let mut st = self.conn.prepare_cached(&q).map_err(sql)?;
        st.execute([id]).map(|_| ()).map_err(sql)
    }

    /// A row that does not open is an error: without it, two sides that
    /// differ would look like something else than they are.
    fn all<T: DeserializeOwned>(&self, table: &str) -> Result<Vec<(String, T)>, String> {
        let q = format!("SELECT id, row FROM {table}");
        let mut st = self.conn.prepare_cached(&q).map_err(sql)?;
        let rows = st
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            })
            .map_err(sql)?;
        rows.map(|r| {
            let (id, row) = r.map_err(sql)?;
            let what = self.sealer.open(&format!("{table} {id}"), &row);
            let what = what.ok_or("the last agreed state cannot be read; rejoin the folder")?;
            Ok((id, what))
        })
        .collect()
    }

    pub fn entries(&self) -> Result<HashMap<Id, Entry>, String> {
        let rows = self.all("entry")?.into_iter();
        rows.map(|(id, e)| Ok((Id::parse_hex(&id).map_err(|e| e.message)?, e)))
            .collect()
    }

    pub fn agree(&self, id: Id, e: &Entry) -> Result<(), String> {
        self.put("entry", &id.hex(), e)
    }

    pub fn forget(&self, ids: &[Id]) -> Result<(), String> {
        self.conn.execute_batch("BEGIN").map_err(sql)?;
        for id in ids {
            self.drop("entry", &id.hex())?;
        }
        self.conn.execute_batch("COMMIT").map_err(sql)
    }

    pub fn sent(&self) -> Result<Vec<(String, Sent)>, String> {
        self.all("sent")
    }

    pub fn send(&self, tag: &str, what: &Sent) -> Result<(), String> {
        self.put("sent", tag, what)
    }

    pub fn arrived(&self, tag: &str) -> Result<(), String> {
        self.drop("sent", tag)
    }

    pub fn fact<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, String> {
        let row: Option<Vec<u8>> = self
            .conn
            .query_row("SELECT row FROM fact WHERE id = ?1", [name], |r| r.get(0))
            .optional()
            .map_err(sql)?;
        let open = |row: Vec<u8>| {
            let what = self.sealer.open(&format!("fact {name}"), &row);
            what.ok_or("the last agreed state cannot be read; rejoin the folder".to_string())
        };
        row.map(open).transpose()
    }

    pub fn note<T: Serialize>(&self, name: &str, what: &T) -> Result<(), String> {
        self.put("fact", name, what)
    }

    /// Forgets everything that was agreed, for a new beginning.
    pub fn clear(&self) -> Result<(), String> {
        let all = "BEGIN; DELETE FROM entry; DELETE FROM sent; DELETE FROM fact; COMMIT";
        self.conn.execute_batch(all).map_err(sql)
    }
}
