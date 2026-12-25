//! Where the new versions of a folder should go: the identifiers of storage
//! targets, in the order of preference, that a folder names or inherits. In
//! the history it is the placement policy of docs/ARCHIVE-FORMAT.md. A
//! client sends the identifiers with an upload; the service never learns
//! the folder.

use drive_archive::catalog::NodeKind;
use drive_archive::model::{caps, OpKind, Operation};
use drive_archive::{ArchiveError, Id};
use serde_json::{json, Value};

use crate::session::Session;
use crate::view::{commit, has_caps, node};
use crate::Result;

/// The most targets that one policy names, and the longest identifier.
pub const MOST: usize = 16;
pub const LONGEST: usize = 64;

/// The bytes of a policy: each identifier on a line of its own. Without any
/// the folder inherits.
pub fn encode(targets: &[String]) -> Result<Vec<u8>> {
    if targets.len() > MOST {
        return Err(ArchiveError::invalid(format!(
            "a folder names at most {MOST} storages"
        )));
    }
    let mut out = String::new();
    for (i, t) in targets.iter().enumerate() {
        if !valid(t) || targets[..i].contains(t) {
            return Err(ArchiveError::invalid(format!(
                "{t:?} is no name of a storage, or is there twice"
            )));
        }
        out += t;
        out.push('\n');
    }
    if out.is_empty() {
        out.push('\n');
    }
    Ok(out.into_bytes())
}

fn valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= LONGEST
        && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// The targets of a policy. What another writer put there and this does not
/// understand names none, and then the folder inherits.
pub fn decode(policy: &[u8]) -> Vec<String> {
    let Ok(text) = std::str::from_utf8(policy) else {
        return Vec::new();
    };
    // Every line of ours ends, so that other text is never taken for one.
    let Some(text) = text.strip_suffix('\n') else {
        return Vec::new();
    };
    let ids: Vec<String> = text.split('\n').map(String::from).collect();
    if ids.len() > MOST || !ids.iter().all(|i| valid(i)) {
        return Vec::new();
    }
    ids
}

/// The targets for new versions in a folder, and the folder that names them.
pub fn of(s: &Session, folder: Id) -> (Vec<String>, Option<Id>) {
    let mut at = folder;
    // A cycle cannot be in a verified catalog; the bound is for certain.
    for _ in 0..s.catalog.nodes.len() {
        let Some(n) = s.catalog.nodes.get(&at) else {
            break;
        };
        let own = n.placement.as_deref().map(decode).unwrap_or_default();
        if !own.is_empty() {
            return (own, Some(n.id));
        }
        at = n.parent;
    }
    (Vec::new(), None)
}

/// `folderPlacement`: what a folder names, and what holds for it.
pub fn show(s: &Session, req: &Value) -> Result<Value> {
    let n = node(s, req)?;
    let own = n.placement.as_deref().map(decode).unwrap_or_default();
    let (targets, from) = of(s, n.id);
    Ok(json!({
        "id": n.id.hex(),
        "own": own,
        "targets": targets,
        "from": from.filter(|f| *f != n.id).map(|f| s.catalog.display_path(f)),
        "mayChange": has_caps(s, caps::MANAGE),
    }))
}

/// `placeFolder`: a folder names its targets, or inherits with none.
pub fn set(s: &mut Session, req: &Value) -> Result<Value> {
    let targets: Vec<String> = serde_json::from_value(req["targets"].clone())
        .map_err(|_| ArchiveError::invalid("the request needs a list of storages"))?;
    let policy = encode(&targets)?;
    let folder = {
        let n = node(s, req)?;
        if n.kind != NodeKind::Folder {
            return Err(ArchiveError::invalid(
                "only a folder has a storage for its new files",
            ));
        }
        // No operation of the history changes the top folder.
        if n.id == s.state.root() {
            return Err(ArchiveError::invalid(
                "the top folder follows the service; choose the storage of a folder in it",
            ));
        }
        n.id
    };
    if !has_caps(s, caps::MANAGE) {
        return Err(ArchiveError::invalid(
            "only a device with full access chooses the storage of a folder",
        ));
    }
    let revision = commit(s, &[], |_| {
        let mut op = Operation::new(OpKind::SetPlacement, folder);
        op.placement = Some(policy.clone());
        Ok(op)
    })?;
    Ok(json!({ "revision": revision }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_policy_comes_back_and_a_strange_one_names_nothing() {
        let ids = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for l in [ids(&["a"]), ids(&["server-disk", "second-copy"]), ids(&[])] {
            assert_eq!(decode(&encode(&l).unwrap()), l);
        }
        for strange in [
            &b""[..],
            b"\n\n",
            b"policy",
            b"a b\n",
            b"\xff\n",
            b"a\n\nb\n",
        ] {
            assert!(decode(strange).is_empty(), "{strange:?}");
        }
        for bad in [
            ids(&["a", "a"]),
            ids(&["a\nb"]),
            ids(&[""]),
            vec!["x".into(); 17],
        ] {
            assert!(encode(&bad).is_err(), "{bad:?}");
        }
    }
}
