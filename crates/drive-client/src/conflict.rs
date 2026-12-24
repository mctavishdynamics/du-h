//! Two devices that change the same file at the same time: the later version
//! becomes a file of its own beside the other one, and both stay.
//! CatalogMutation states the rule; the daemon and the browser ask here.

use std::collections::HashSet;

use drive_archive::kit::format_date;
use drive_archive::names::{collision_key, MAX_NAME_BYTES};
use drive_archive::Id;

use crate::view::numbered;
use crate::Session;

const MARK: &str = " (conflict from ";
/// A label is a help in the name, and leaves room for the name itself.
const LABEL_CHARACTERS: usize = 40;

impl Session {
    /// The name that a new version of `file` gets as a file of its own,
    /// because another device made one after revision `started`. `started` is
    /// the head that this device knew when the person gave it the version.
    /// None when the version goes on top of the file. `taken` are the
    /// collision keys of the folder.
    pub fn conflict_name(&self, file: Id, started: u64, taken: &HashSet<String>) -> Option<String> {
        let node = self.catalog.node(file)?;
        let foreign = |revision: u64| {
            let signer = self
                .history
                .at(revision)
                .and_then(|n| self.archive.revisions.get(&n.digest))
                .map(|r| r.revision.signer_device);
            signer != Some(self.state.device())
        };
        let newer = node.versions.iter().filter(|v| v.revision > started);
        if !newer.into_iter().any(|v| foreign(v.revision)) {
            return None;
        }
        Some(self.name_beside(&node.name_text(), taken))
    }

    /// A conflict name of this device for a file with this name.
    pub fn name_beside(&self, name: &str, taken: &HashSet<String>) -> String {
        let name = named(name, &self.state.device_label, &format_date((self.clock)()));
        if taken.contains(&collision_key(&name)) {
            numbered(&name, taken)
        } else {
            name
        }
    }
}

/// Whether the lists mark this name as one side of a conflict, until the
/// person renames or deletes it.
pub fn is_conflict(name: &str) -> bool {
    name.split_once(MARK)
        .is_some_and(|(stem, rest)| !stem.is_empty() && rest.contains(')'))
}

/// `report (conflict from laptop 2026-12-24).txt`, cut so that it is a valid
/// name, with room for a number.
fn named(name: &str, label: &str, date: &str) -> String {
    let label: String = label
        .chars()
        .map(|c| if c == '/' || c.is_control() { '-' } else { c })
        .take(LABEL_CHARACTERS)
        .collect();
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 32 => name.split_at(i),
        _ => (name, ""),
    };
    let end = format!("{MARK}{} {date}){ext}", label.trim());
    let mut room = MAX_NAME_BYTES.saturating_sub(end.len() + 8).min(stem.len());
    while !stem.is_char_boundary(room) {
        room -= 1;
    }
    format!("{}{end}", &stem[..room])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conflict_name_is_valid_and_marked() {
        let one = named("report.txt", "my laptop", "2026-12-24");
        assert_eq!(one, "report (conflict from my laptop 2026-12-24).txt");
        for name in [
            "a".repeat(255),
            "ä.".repeat(85),
            ".hidden".into(),
            "é".repeat(120) + ".txt",
        ] {
            for label in ["", "a/b\n", &"ü".repeat(300)] {
                let n = named(&name, label, "2026-12-24");
                drive_archive::names::validate(n.as_bytes()).unwrap();
                assert!(n.len() + 8 <= MAX_NAME_BYTES && is_conflict(&n), "{n}");
            }
        }
        assert!(!is_conflict("report (2).txt") && !is_conflict(" (conflict from a b)"));
    }
}
