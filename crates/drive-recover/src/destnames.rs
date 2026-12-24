//! Destination name rules: probing a volume, Windows rules and the
//! deterministic assignment of written names.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use drive_archive::{names, Id};

/// What a probe found about one destination volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Probe {
    pub case_sensitive: bool,
    pub normalization_sensitive: bool,
    pub windows_names_accepted: bool,
    /// True when a path longer than [`LONG_PATH`] characters worked.
    pub long_paths: bool,
    /// True when the probe ran; false means the strictest rules apply.
    pub ran: bool,
    /// True when the owner forced Windows rules.
    pub forced_windows: bool,
}

impl Probe {
    pub fn strictest() -> Self {
        Self {
            case_sensitive: false,
            normalization_sensitive: false,
            windows_names_accepted: false,
            long_paths: false,
            ran: false,
            forced_windows: false,
        }
    }

    pub fn windows_rules(&self) -> bool {
        self.forced_windows || !self.windows_names_accepted
    }

    /// Whether a path longer than [`LONG_PATH`] characters may fail here, or
    /// on the Windows computer that the owner chose the rules for.
    pub fn reports_long_paths(&self) -> bool {
        self.forced_windows || !self.long_paths
    }

    /// The key that decides whether two written names collide on this
    /// destination.
    pub fn key(&self, name: &str) -> String {
        let forced = self.forced_windows;
        let mut key = if self.normalization_sensitive && !forced {
            name.to_string()
        } else {
            names::nfc(name)
        };
        if !self.case_sensitive || forced {
            key = names::simple_fold(&key);
        }
        key
    }

    pub fn describe(&self) -> String {
        format!(
            "{}case {}, normalization {}, Windows names {}{}",
            if self.ran {
                ""
            } else {
                "probe did not run, strictest rules: "
            },
            if self.case_sensitive {
                "sensitive"
            } else {
                "insensitive"
            },
            if self.normalization_sensitive {
                "sensitive"
            } else {
                "insensitive"
            },
            if self.windows_names_accepted {
                "accepted"
            } else {
                "refused"
            },
            if self.forced_windows {
                ", Windows rules forced"
            } else {
                ""
            }
        )
    }

    pub fn journal_line(&self) -> String {
        format!(
            "probe case={} nfc={} windows={} long={} ran={} forced={}",
            self.case_sensitive as u8,
            self.normalization_sensitive as u8,
            self.windows_names_accepted as u8,
            self.long_paths as u8,
            self.ran as u8,
            self.forced_windows as u8
        )
    }
}

/// Probes the volume of `dir` in a temporary directory that it removes. It
/// never decides from the name of the operating system.
pub fn probe(dir: &Path, forced_windows: bool) -> Probe {
    let tmp = dir.join(format!(".drive-probe-{}", Id::random().hex()));
    let result = (|| -> std::io::Result<Probe> {
        fs::create_dir(&tmp)?;
        fs::write(tmp.join("a"), b"")?;
        let case_sensitive = fs::symlink_metadata(tmp.join("A")).is_err();
        fs::write(tmp.join("\u{e9}"), b"")?;
        let normalization_sensitive = fs::symlink_metadata(tmp.join("e\u{301}")).is_err();
        let mut windows_names_accepted = true;
        for name in [
            "a:b",
            "q?",
            "aux",
            "NUL.tar.gz",
            "end.",
            "end ",
            "x<y",
            "COM\u{b9}",
        ] {
            let path = tmp.join(name);
            match fs::write(&path, b"") {
                Ok(()) => {
                    // Some file systems accept a name but store another.
                    let listed = fs::read_dir(&tmp)?
                        .filter_map(|e| e.ok())
                        .any(|e| e.file_name() == name);
                    if !listed {
                        windows_names_accepted = false;
                    }
                }
                Err(_) => windows_names_accepted = false,
            }
        }
        Ok(Probe {
            case_sensitive,
            normalization_sensitive,
            windows_names_accepted,
            long_paths: long_path_works(&tmp),
            ran: true,
            forced_windows,
        })
    })();
    let _ = fs::remove_dir_all(&tmp);
    match result {
        Ok(p) => p,
        Err(_) => Probe {
            forced_windows,
            ..Probe::strictest()
        },
    }
}

/// The longest path, in characters, that every destination takes.
pub const LONG_PATH: usize = 260;

/// Tries a path longer than [`LONG_PATH`] characters below `dir`.
fn long_path_works(dir: &Path) -> bool {
    let deep = dir.join("p".repeat(120)).join("q".repeat(120));
    let file = deep.join("r".repeat(60));
    fs::create_dir_all(&deep).is_ok() && fs::write(file, b"").is_ok()
}

const FORBIDDEN: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

fn is_reserved_base(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or("");
    let upper: String = base.chars().flat_map(char::to_uppercase).collect();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    for prefix in ["COM", "LPT"] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            let mut chars = rest.chars();
            if let (Some(c), None) = (chars.next(), chars.next()) {
                if ('1'..='9').contains(&c) || matches!(c, '\u{b9}' | '\u{b2}' | '\u{b3}') {
                    return true;
                }
            }
        }
    }
    false
}

/// Applies the Windows rules: each forbidden character and a trailing
/// period or space becomes an underscore, and a reserved base name gets an
/// underscore appended.
pub fn windows_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| {
            if FORBIDDEN.contains(&c) || (c as u32) < 32 {
                '_'
            } else {
                c
            }
        })
        .collect();
    if out.ends_with('.') || out.ends_with(' ') {
        out.pop();
        out.push('_');
    }
    if is_reserved_base(&out) {
        let (base, rest) = match out.find('.') {
            Some(at) => (out[..at].to_string(), out[at..].to_string()),
            None => (out.clone(), String::new()),
        };
        out = format!("{base}_{rest}");
    }
    out
}

/// Splits a name into its base and its extension, with the period.
pub fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(at) if at > 0 => (&name[..at], &name[at..]),
        _ => (name, ""),
    }
}

/// The longest name that file systems take, in bytes.
pub const MAX_NAME: usize = 255;

/// `base`, `suffix` and `ext` in one name of at most 255 bytes (format
/// section 15): the base loses characters from its end, down to one, then
/// the extension does.
pub fn fit(base: &str, suffix: &str, ext: &str) -> String {
    let (mut base, mut ext) = (base, ext);
    let cut = |s: &str| s.char_indices().next_back().map_or(0, |(at, _)| at);
    while base.len() + suffix.len() + ext.len() > MAX_NAME {
        if cut(base) > 0 {
            base = &base[..cut(base)];
        } else if !ext.is_empty() {
            ext = &ext[..cut(ext)];
        } else {
            break;
        }
    }
    format!("{base}{suffix}{ext}")
}

/// Assigns written names in one destination folder.
pub struct FolderNames<'p> {
    probe: &'p Probe,
    used: HashSet<String>,
    /// Keys of entries that the owner already has in the folder.
    user: HashSet<String>,
}

/// The decision for one entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Assigned {
    /// Write under this name; the reason is set when it differs from the
    /// stored name.
    Write {
        name: String,
        reason: Option<String>,
        overwrite: bool,
    },
    /// Skip: an entry of the owner has this name.
    SkipExisting { name: String },
}

/// What to do when a name equals an entry that the owner has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollisionPolicy {
    Skip,
    KeepBoth,
    Overwrite,
}

impl<'p> FolderNames<'p> {
    pub fn new(probe: &'p Probe, user_entries: impl IntoIterator<Item = String>) -> Self {
        let user = user_entries.into_iter().map(|n| probe.key(&n)).collect();
        Self {
            probe,
            used: HashSet::new(),
            user,
        }
    }

    /// Keeps names of the program itself from every entry.
    pub fn reserve<'n>(&mut self, names: impl IntoIterator<Item = &'n str>) {
        for n in names {
            self.used.insert(self.probe.key(n));
        }
    }

    /// Assigns the name for an entry. Callers present entries in the order
    /// of their stored name bytes, so two runs give the same names.
    pub fn assign(
        &mut self,
        wanted: &str,
        reason: Option<String>,
        policy: CollisionPolicy,
        mergeable: bool,
    ) -> Assigned {
        self.assign_again(wanted, reason, policy, mergeable, None)
    }

    /// As [`FolderNames::assign`], for an entry that an earlier run wrote
    /// under the name `mine`: that name is free for it.
    pub fn assign_again(
        &mut self,
        wanted: &str,
        mut reason: Option<String>,
        policy: CollisionPolicy,
        mergeable: bool,
        mine: Option<&str>,
    ) -> Assigned {
        let mine = mine.map(|m| self.probe.key(m));
        let mut name = wanted.to_string();
        if self.probe.windows_rules() {
            let mapped = windows_name(&name);
            if mapped != name {
                reason.get_or_insert_with(|| "destination name rules".into());
                name = mapped;
            }
        }
        let mut overwrite = false;
        let key = self.probe.key(&name);
        let taken_here = self.used.contains(&key);
        let taken_user = self.user.contains(&key) && mine.as_ref() != Some(&key);
        if taken_here || (taken_user && !mergeable) {
            if !taken_here && taken_user {
                match policy {
                    CollisionPolicy::Skip => return Assigned::SkipExisting { name },
                    CollisionPolicy::Overwrite => overwrite = true,
                    CollisionPolicy::KeepBoth => {}
                }
            }
            if !overwrite {
                let (base, ext) = split_extension(&name);
                let (base, ext) = (base.to_string(), ext.to_string());
                let mut n = 1;
                loop {
                    let candidate = fit(&base, &format!(" ~{n}"), &ext);
                    let k = self.probe.key(&candidate);
                    if !self.used.contains(&k)
                        && (!self.user.contains(&k) || mine.as_ref() == Some(&k))
                    {
                        name = candidate;
                        break;
                    }
                    n += 1;
                }
                reason.get_or_insert_with(|| "name collision on the destination".into());
            }
        }
        self.used.insert(self.probe.key(&name));
        Assigned::Write {
            name,
            reason,
            overwrite,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_rules() {
        assert_eq!(windows_name("a:b"), "a_b");
        assert_eq!(windows_name("aux.c"), "aux_.c");
        assert_eq!(windows_name("NUL.tar.gz"), "NUL_.tar.gz");
        assert_eq!(windows_name("COM\u{b9}"), "COM\u{b9}_");
        assert_eq!(windows_name("ends."), "ends_");
        assert_eq!(windows_name("Test\u{ff1a}1.jpg"), "Test\u{ff1a}1.jpg");
        assert_eq!(windows_name("auxiliary"), "auxiliary");
    }

    #[test]
    fn long_names_fit() {
        let ascii = format!("{}.txt", "n".repeat(251));
        let (base, ext) = split_extension(&ascii);
        assert_eq!(
            fit(base, " (rev 7)", ext),
            format!("{} (rev 7).txt", "n".repeat(243))
        );
        // Whole characters only.
        let name = fit(&"\u{e9}".repeat(125), " ~1", ".text");
        assert_eq!(name, format!("{} ~1.text", "\u{e9}".repeat(123)));
        // An extension that leaves no room is cut as well.
        let name = fit("ab", " ~1", &format!(".{}", "x".repeat(252)));
        assert_eq!(name, format!("a ~1.{}", "x".repeat(250)));
        assert_eq!(fit("a", " ~1", ".b"), "a ~1.b");
    }

    #[test]
    fn deterministic_suffixes() {
        let probe = Probe::strictest();
        let mut f = FolderNames::new(&probe, Vec::new());
        assert_eq!(
            f.assign("FILE.txt", None, CollisionPolicy::Skip, false),
            Assigned::Write {
                name: "FILE.txt".into(),
                reason: None,
                overwrite: false
            }
        );
        let Assigned::Write { name, .. } = f.assign("file.txt", None, CollisionPolicy::Skip, false)
        else {
            panic!()
        };
        assert_eq!(name, "file ~1.txt");
        let mut f = FolderNames::new(&probe, vec!["x.txt".to_string()]);
        assert!(matches!(
            f.assign("X.txt", None, CollisionPolicy::Skip, false),
            Assigned::SkipExisting { .. }
        ));
    }
}
