//! Which entries a synchronization leaves alone, by patterns as shells know
//! them: `*` and `?` stay within a name, `**` crosses folders. A pattern
//! without a slash fits a name anywhere.

/// Files of the system, of browsers and of office programs that are never
/// meant for another computer.
const USUAL: &[&str] = &[
    ".DS_Store",
    "Thumbs.db",
    "desktop.ini",
    "*.part",
    "*.crdownload",
    "~$*",
    ".~lock.*#",
    ".*.sw?",
    ".fuse_hidden*",
    ".nfs*",
    ".Trash-*",
    ".drive-*",
];

#[derive(Clone, Default)]
pub struct Ignore(Vec<String>);

impl Ignore {
    pub fn new(own: &[String]) -> Self {
        let own = own.iter().map(|p| p.trim_matches('/').to_string());
        let usual = USUAL.iter().map(|p| p.to_string());
        Self(usual.chain(own.filter(|p| !p.is_empty())).collect())
    }

    /// Whether this entry is ignored by itself; what lies below an ignored
    /// folder is never asked for.
    pub fn covers(&self, rel: &str) -> bool {
        let name = rel.rsplit('/').next().unwrap_or(rel);
        let fits = |p: &String| match p.contains('/') {
            true => fits(p.as_bytes(), rel.as_bytes()),
            false => fits(p.as_bytes(), name.as_bytes()),
        };
        self.0.iter().any(fits)
    }
}

/// Without recursion, so that no pattern takes long: only the last star of
/// each kind is tried again.
fn fits(p: &[u8], s: &[u8]) -> bool {
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    let mut deep: Option<(usize, usize)> = None;
    loop {
        if p[i..].starts_with(b"**") {
            i += 2;
            // `**/` also stands for no folder at all.
            if p.get(i) == Some(&b'/') && (j == 0 || s[j - 1] == b'/') {
                i += 1;
            }
            (deep, star) = (Some((i, j)), None);
            continue;
        }
        if p.get(i) == Some(&b'*') {
            i += 1;
            star = Some((i, j));
            continue;
        }
        if j == s.len() && i == p.len() {
            return true;
        }
        if j < s.len() && i < p.len() && (p[i] == s[j] || (p[i] == b'?' && s[j] != b'/')) {
            (i, j) = (i + 1, j + 1);
            continue;
        }
        if let Some((a, b)) = star.filter(|(_, b)| s.get(*b).is_some_and(|c| *c != b'/')) {
            (i, j) = (a, b + 1);
            star = Some((a, b + 1));
        } else if let Some((a, b)) = deep.filter(|(_, b)| *b < s.len()) {
            (i, j) = (a, b + 1);
            (deep, star) = (Some((a, b + 1)), None);
        } else {
            return false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_fit_names_and_paths() {
        let own = ["*.tmp", "build/", "docs/*.pdf", "a/**/z", "x?"].map(String::from);
        let i = Ignore::new(&own);
        for yes in [
            "a.tmp",
            "b/c.tmp",
            "build",
            "b/build",
            "docs/x.pdf",
            "a/z",
            "a/b/c/z",
            "xy",
            ".drive-sync",
            "Thumbs.db",
            "q/~$letter.docx",
            "movie.mkv.part",
        ] {
            assert!(i.covers(yes), "{yes}");
        }
        for no in [
            "tmp",
            "a.tmpx",
            "builds",
            "docs/s/x.pdf",
            "b/docs/x.pdf",
            "a/b",
            "x",
            "xyz",
            "azz",
            "a.party",
        ] {
            assert!(!i.covers(no), "{no}");
        }
        assert!(!fits(&b"*a".repeat(200), &b"a".repeat(150)));
    }
}
