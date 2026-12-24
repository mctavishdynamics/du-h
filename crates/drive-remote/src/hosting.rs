//! The account at a service that takes several: its state, a storage of its
//! own, its closure, and everything that the service holds about it. What the
//! service says here is about storage and never about who may read.

use drive_archive::{layout, ArchiveError, Digest, Id};
use drive_client::Result;
use drive_protocol as wire;
use drive_protocol::account::{
    secret_of, AcceptAccount, AccountInfo, CloseAccount, ExportPage, SetStorage,
};
use serde_json::{json, Value};

use crate::{Failure, RemoteStore, JSON_LIMIT};

/// The code of a new invitation, and the digest of its secret for the service.
pub fn new_code() -> (String, Digest) {
    let secret = [Id::random().0, Id::random().0].concat();
    let code = format!("{}{}", wire::account::ACCOUNT_CODE, hex::encode(&secret));
    (code, Digest::of(&secret))
}

/// The kind of storage in the words of [`crate::profile`], for each
/// arrangement that a service with several accounts names.
pub fn kind_of(arrangement: &str) -> String {
    format!("hosted-{arrangement}")
}

impl RemoteStore {
    pub fn account(&self) -> Result<AccountInfo> {
        let read = || self.send("GET", &Self::path("/account"), &[]);
        self.retrying(read).map_err(|e| match &e {
            Failure::Problem(p) if p.code == "notFound" => ArchiveError::new(
                drive_archive::ErrorKind::Unsupported,
                "the service is older than this app and says nothing about accounts; update the service first",
            ),
            _ => e.into_error(),
        })
    }

    /// Accepts the invitation of an administrator.
    pub fn accept_account(&self, code: &str) -> Result<AccountInfo> {
        let secret = secret_of(code).ok_or_else(|| {
            ArchiveError::invalid(
                "this is no code of an account; it begins with drive-account- and has 64 letters and digits after it",
            )
        })?;
        self.change_account("POST", "/account/accept", &AcceptAccount { secret })
    }

    /// Asks for the closure. The vaults are those that the person was shown.
    pub fn close_account(&self, vaults: Vec<String>) -> Result<AccountInfo> {
        self.change_account("POST", "/account/close", &CloseAccount { vaults })
    }

    pub fn reopen_account(&self) -> Result<AccountInfo> {
        self.change_account("POST", "/account/reopen", &json!({}))
    }

    /// Names the storage of the account, or forgets it.
    pub fn set_account_storage(&self, to: Option<&SetStorage>) -> Result<AccountInfo> {
        match to {
            Some(s) => self.change_account("PUT", "/account/storage", s),
            None => self.change_account("DELETE", "/account/storage", &json!({})),
        }
    }

    fn change_account(
        &self,
        method: &str,
        path: &str,
        body: &impl serde::Serialize,
    ) -> Result<AccountInfo> {
        self.retrying(|| self.json(method, &Self::path(path), body))
            .map_err(Failure::into_error)
    }

    /// The records of the account, as the service writes them.
    pub fn account_records(&self) -> Result<Vec<u8>> {
        self.retrying(|| self.exchange("GET", &Self::path("/account/records"), &[], JSON_LIMIT))
            .map_err(Failure::into_error)
    }

    /// One page of the files of the recovery root of a vault. A key that
    /// would leave the folder of an export is an error.
    pub fn export_page(&self, vault: Id, after: Option<&str>) -> Result<ExportPage> {
        let mut path = Self::path(&format!("/account/exports/{vault}"));
        if let Some(after) = after {
            path += &format!("?after={after}");
        }
        let page: ExportPage = self
            .retrying(|| self.send("GET", &path, &[]))
            .map_err(Failure::into_error)?;
        let mut keys = page.files.iter().map(|f| &f.key).chain(&page.next);
        match keys.find(|k| !is_plain_key(k)) {
            Some(k) => Err(ArchiveError::invalid(format!(
                "the service names a file {k:?}, which is no file of a recovery root"
            ))),
            None => Ok(page),
        }
    }

    /// One of these files, checked against its digest. `None` when the
    /// service lost it.
    pub fn export_file(&self, vault: Id, key: &str, digest: &Digest) -> Result<Option<Vec<u8>>> {
        let path = Self::path(&format!("/account/exports/{vault}/file?key={key}"));
        match self.retrying(|| self.exchange("GET", &path, &[], JSON_LIMIT)) {
            Ok(bytes) if Digest::of(&bytes) == *digest => Ok(Some(bytes)),
            Ok(_) => Err(ArchiveError::invalid(format!(
                "the service sent other bytes than it named for {key}"
            ))),
            Err(Failure::Problem(p)) if matches!(p.code.as_str(), "fileMissing" | "notFound") => {
                Ok(None)
            }
            Err(e) => Err(e.into_error()),
        }
    }

    /// What the storage is, for the choice of a profile.
    pub fn storage_kinds(&self) -> Result<Vec<String>> {
        let s: wire::Storage = self.storage()?;
        Ok(match &s.arrangement {
            Some(a) => vec![kind_of(a)],
            None => s.targets.into_iter().map(|t| t.kind).collect(),
        })
    }
}

/// Whether a key is a relative path below the published layout, in letters
/// that need no escape anywhere. The service must not choose where a client
/// writes.
fn is_plain_key(key: &str) -> bool {
    let root = layout::RECORDS_PREFIX.split('/').next().unwrap_or("");
    let part = |p: &str| {
        !p.is_empty()
            && !p.starts_with('.')
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    };
    key.split('/').next() == Some(root) && key.contains('/') && key.split('/').all(part)
}

/// What a closure takes away, one sentence each, before anybody agrees. A
/// vault has the name that this device knows, or its identifier.
pub fn losses(a: &AccountInfo, name: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let mut out = Vec::new();
    for v in &a.vaults {
        let short: String = v.vault_id.chars().take(8).collect();
        let what = match (name(&v.vault_id), v.shared) {
            (Some(n), true) => format!("The shared folder {n}"),
            (Some(n), false) => format!("The vault {n}"),
            (None, true) => format!("A shared folder ({short})"),
            (None, false) => format!("The vault {short}"),
        };
        let people = match v.people {
            0 => String::new(),
            1 => ", and one other person loses access to it".into(),
            n => format!(", and {n} other people lose access to it"),
        };
        let left = match &v.independent {
            None if a.storage.is_some() => {
                "No device of yours checked the copy in your own storage, so check it before".into()
            }
            None => {
                "No copy outside the service is known, so nothing of it is left afterwards".into()
            }
            Some(c) if c.number >= v.head => {
                "A copy outside the service held all of it when a device of yours checked last"
                    .into()
            }
            Some(c) => format!(
                "A copy outside the service reaches revision {} of {}; what is newer is lost",
                c.number, v.head
            ),
        };
        out.push(format!("{what} is deleted{people}. {left}."));
    }
    if a.storage.is_some() {
        out.push(
            "Your own storage keeps what is in it. The service forgets how to reach it.".into(),
        );
    }
    out
}

/// The answer of the service with the words of [`losses`], for every client.
pub fn shown(a: &AccountInfo, name: impl Fn(&str) -> Option<String>) -> Value {
    let mut v = serde_json::to_value(a).expect("an account is JSON");
    for one in v["vaults"].as_array_mut().into_iter().flatten() {
        one["name"] = json!(one["vaultId"].as_str().and_then(&name));
    }
    v["losses"] = json!(losses(a, name));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use drive_protocol::account::{AccountVault, IndependentCopy};

    #[test]
    fn a_key_never_leaves_the_folder() {
        let vault = Id([7; 16]);
        assert!(is_plain_key(&layout::bootstrap_key(&vault)));
        assert!(is_plain_key(&layout::object_key(&vault, &Id([8; 16]))));
        assert!(is_plain_key(&layout::new_record_key(&vault)));
        for bad in [
            "",
            "archive",
            "archive/",
            "/archive/a",
            "archive/../../a",
            "archive//a",
            "archive/./a",
            "archive/.hidden",
            "archive/a\\b",
            "archive/a&key=b",
            "archive/a\n",
            "account.json",
            "other/a",
        ] {
            assert!(!is_plain_key(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_new_code_is_the_one_that_is_accepted() {
        let (code, digest) = new_code();
        let secret = hex::decode(secret_of(&code).unwrap()).unwrap();
        assert_eq!((secret.len(), Digest::of(&secret)), (32, digest));
        assert_ne!(new_code().0, code);
    }

    #[test]
    fn a_closure_names_each_loss() {
        let vault = |id: &str, shared, people, reaches: Option<u64>| AccountVault {
            vault_id: id.into(),
            shared,
            stored_bytes: 1,
            head: 9,
            people,
            independent: reaches.map(|number| IndependentCopy {
                target_id: "t".into(),
                own: true,
                number,
                at: 1,
            }),
        };
        let a = AccountInfo {
            hosted: true,
            state: "active".into(),
            administrator: false,
            storage_offered: false,
            used_bytes: 0,
            quota_bytes: None,
            closing: None,
            storage: None,
            vaults: vec![
                vault("aaaaaaaaaaaa", false, 0, None),
                vault("bbbbbbbbbbbb", true, 2, Some(7)),
                vault("cccccccccccc", true, 1, Some(9)),
            ],
        };
        let mut mirrored = a.clone();
        mirrored.storage = Some(
            serde_json::from_value(json!({
                "targetId": "t", "kind": "mirror", "endpoint": "", "region": "", "bucket": "b",
                "prefix": "", "whole": true, "lag": 0, "pendingObjects": 0, "pendingBytes": 0
            }))
            .unwrap(),
        );
        let l = losses(&mirrored, |_| None);
        assert!(l[0].contains("check it before"), "{}", l[0]);
        assert!(l[3].contains("Your own storage keeps"), "{}", l[3]);
        let l = losses(&a, |id| id.starts_with('b').then(|| "Trip".into()));
        assert!(l[0].contains("aaaaaaaa is deleted. No copy"), "{}", l[0]);
        assert!(l[1].contains("Trip") && l[1].contains("2 other people"));
        assert!(l[1].contains("revision 7 of 9"), "{}", l[1]);
        assert!(l[2].contains("one other person") && l[2].contains("all of it"));
    }
}
