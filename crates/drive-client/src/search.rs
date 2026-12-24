//! Local search over names and paths, and over the fields that devices
//! extracted from the content of files. The index lives only in the memory
//! of an authorized client, built from its decrypted catalog; queries never
//! leave the client, and the service has no plaintext query and no index.
//! Matching folds case and normalization with the collision key, so a query
//! finds a name in any case and in any Unicode normalization.

use drive_archive::catalog::{Catalog, NodeKind};
use drive_archive::names::collision_key;
use drive_archive::Id;
use std::sync::Arc;

use crate::content::{extract_for, Content, ContentIndex};
use crate::session::Session;

/// One indexed entry.
#[derive(Clone, Debug)]
struct Entry {
    id: Id,
    path: String,
    folded_path: String,
    folded_name: String,
    folder: bool,
    trashed: bool,
    /// The fields of the content of the current version, once extracted.
    content: Option<Arc<Content>>,
}

/// A match, with its folder path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub id: Id,
    pub path: String,
    pub folder: bool,
    pub trashed: bool,
    /// The field of the content that holds what the path does not.
    pub within: Option<String>,
}

/// How much of the scope the index covers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Coverage {
    pub indexed: usize,
    pub total: usize,
    /// The revision that the index was built from.
    pub revision: u64,
    /// The files whose content can be indexed, those that are, and those of
    /// them of which only the beginning is.
    pub content: usize,
    pub content_indexed: usize,
    pub content_cut: usize,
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
                content: None,
            });
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Self {
            coverage: Coverage {
                indexed: entries.len(),
                total,
                revision: catalog.revision,
                ..Default::default()
            },
            entries,
        }
    }

    /// Takes the fields of the content into the index, as far as the signer
    /// of each fragment may still derive at the verified head.
    pub fn attach(&mut self, s: &Session, content: &ContentIndex) {
        let c = &mut self.coverage;
        (c.content, c.content_indexed, c.content_cut) = (0, 0, 0);
        for e in &mut self.entries {
            e.content = None;
            let Some(n) = s.catalog.nodes.get(&e.id) else {
                continue;
            };
            let Some(v) = n
                .current_version()
                .filter(|_| extract_for(&n.name).is_some())
            else {
                continue;
            };
            e.content = content.of(s, v);
            if !e.trashed {
                c.content += 1;
                c.content_indexed += e.content.is_some() as usize;
                c.content_cut += e.content.as_ref().is_some_and(|x| x.cut) as usize;
            }
        }
    }

    pub fn coverage(&self) -> Coverage {
        self.coverage
    }

    /// Entries of which the path or the content holds every term of the
    /// query. Matches in the name come before matches only in a folder path,
    /// and those before matches in the content; trash comes last.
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
            .filter(|e| {
                terms.iter().all(|t| {
                    e.folded_path.contains(t.as_str())
                        || e.content.as_ref().is_some_and(|c| c.holds(t).is_some())
                })
            })
            .map(|e| {
                let in_name = terms.iter().all(|t| e.folded_name.contains(t.as_str()));
                let exact = terms.len() == 1 && e.folded_name == terms[0];
                let rank = if exact {
                    0
                } else if in_name {
                    1
                } else if terms.iter().all(|t| e.folded_path.contains(t.as_str())) {
                    2
                } else {
                    3
                };
                (rank + if e.trashed { 4 } else { 0 }, e)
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
                within: terms
                    .iter()
                    .find(|t| !e.folded_path.contains(t.as_str()))
                    .and_then(|t| e.content.as_ref()?.holds(t))
                    .map(String::from),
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
            content: None,
        };
        let index = SearchIndex {
            coverage: Coverage {
                indexed: 300,
                total: 300,
                revision: 1,
                ..Default::default()
            },
            entries: (0..300).map(entry).collect(),
        };
        let (hits, found) = index.find("photo", false, 200);
        assert_eq!((hits.len(), found), (200, 300));
        assert_eq!(index.find("", false, 200).1, 0);
    }
}
