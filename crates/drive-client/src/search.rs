//! Local search over names and paths. The index lives only in the memory
//! of an authorized client, built from its decrypted catalog; queries never
//! leave the client, and the service has no plaintext query and no index.
//! Matching folds case and normalization with the collision key, so a query
//! finds a name in any case and in any Unicode normalization.

use drive_archive::catalog::{Catalog, NodeKind};
use drive_archive::names::collision_key;
use drive_archive::Id;

/// One indexed entry.
#[derive(Clone, Debug)]
struct Entry {
    id: Id,
    path: String,
    folded_path: String,
    folded_name: String,
    folder: bool,
    trashed: bool,
}

/// A match, with its folder path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub id: Id,
    pub path: String,
    pub folder: bool,
    pub trashed: bool,
}

/// How much of the scope the index covers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Coverage {
    pub indexed: usize,
    pub total: usize,
    /// The revision that the index was built from.
    pub revision: u64,
}

impl Coverage {
    pub fn complete(&self) -> bool {
        self.indexed == self.total
    }
}

#[derive(Clone, Debug, Default)]
pub struct SearchIndex {
    entries: Vec<Entry>,
    coverage: Coverage,
}

impl SearchIndex {
    /// Indexes every live node of the catalog that is not in the reserved
    /// system area, trash included.
    pub fn build(catalog: &Catalog) -> Self {
        let mut entries = Vec::new();
        let mut total = 0;
        for n in catalog.nodes.values() {
            if n.purged || Some(n.id) == catalog.root || n.is_system() {
                continue;
            }
            total += 1;
            // A name that is not valid text is still found by its readable
            // part.
            let name = n.name_text();
            let path = catalog.display_path(n.id);
            entries.push(Entry {
                id: n.id,
                folded_path: collision_key(&path),
                folded_name: collision_key(&name),
                path,
                folder: n.kind == NodeKind::Folder,
                trashed: catalog.in_trash(n.id),
            });
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Self {
            coverage: Coverage {
                indexed: entries.len(),
                total,
                revision: catalog.revision,
            },
            entries,
        }
    }

    pub fn coverage(&self) -> Coverage {
        self.coverage
    }

    /// Entries whose path holds every term of the query. Matches in the
    /// name come before matches only in a folder path; trash comes last
    /// unless asked for.
    pub fn query(&self, query: &str, include_trash: bool, limit: usize) -> Vec<Hit> {
        self.find(query, include_trash, limit).0
    }

    /// The first `limit` matches in that order, and how many there are.
    pub fn find(&self, query: &str, include_trash: bool, limit: usize) -> (Vec<Hit>, usize) {
        let terms: Vec<String> = query
            .split_whitespace()
            .map(collision_key)
            .filter(|t| !t.is_empty())
            .collect();
        if terms.is_empty() {
            return (Vec::new(), 0);
        }
        let mut scored: Vec<(u8, &Entry)> = self
            .entries
            .iter()
            .filter(|e| include_trash || !e.trashed)
            .filter(|e| terms.iter().all(|t| e.folded_path.contains(t.as_str())))
            .map(|e| {
                let in_name = terms.iter().all(|t| e.folded_name.contains(t.as_str()));
                let exact = terms.len() == 1 && e.folded_name == terms[0];
                let rank = if exact {
                    0
                } else if in_name {
                    1
                } else {
                    2
                };
                (rank + if e.trashed { 3 } else { 0 }, e)
            })
            .collect();
        scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.path.cmp(&b.1.path)));
        let total = scored.len();
        let hits = scored
            .into_iter()
            .take(limit)
            .map(|(_, e)| Hit {
                id: e.id,
                path: e.path.clone(),
                folder: e.folder,
                trashed: e.trashed,
            })
            .collect();
        (hits, total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_list_tells_how_many_matches_there_are() {
        let entry = |i: usize| Entry {
            id: Id::random(),
            path: format!("/photo {i}"),
            folded_path: format!("/photo {i}"),
            folded_name: format!("photo {i}"),
            folder: false,
            trashed: false,
        };
        let index = SearchIndex {
            coverage: Coverage {
                indexed: 300,
                total: 300,
                revision: 1,
            },
            entries: (0..300).map(entry).collect(),
        };
        let (hits, found) = index.find("photo", false, 200);
        assert_eq!((hits.len(), found), (200, 300));
        assert_eq!(index.find("", false, 200).1, 0);
    }
}
