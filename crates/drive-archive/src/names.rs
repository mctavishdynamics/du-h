//! The vault name rules and the collision key.

use crate::error::{ArchiveError, Result};

/// The longest name in bytes.
pub const MAX_NAME_BYTES: usize = 255;

/// The version of the collision key that this crate computes. The first
/// format version pins the Unicode data of the ICU4X 2 libraries.
pub const NAME_KEY_VERSION: &str = "nfc-simple-fold/icu4x-2/unicode-16.0.0";

/// Why a name is not a valid vault name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameProblem {
    NotUtf8,
    Empty,
    TooLong,
    Slash,
    Nul,
    DotOrDotDot,
}

impl NameProblem {
    pub fn text(self) -> &'static str {
        match self {
            Self::NotUtf8 => "the name is not valid UTF-8",
            Self::Empty => "the name is empty",
            Self::TooLong => "the name is longer than 255 bytes",
            Self::Slash => "the name contains a slash",
            Self::Nul => "the name contains a NUL byte",
            Self::DotOrDotDot => "the name is . or ..",
        }
    }
}

/// Checks the vault name rules on the exact name bytes.
pub fn check(name: &[u8]) -> std::result::Result<&str, NameProblem> {
    if name.is_empty() {
        return Err(NameProblem::Empty);
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(NameProblem::TooLong);
    }
    if name.contains(&b'/') {
        return Err(NameProblem::Slash);
    }
    if name.contains(&0) {
        return Err(NameProblem::Nul);
    }
    if name == b"." || name == b".." {
        return Err(NameProblem::DotOrDotDot);
    }
    std::str::from_utf8(name).map_err(|_| NameProblem::NotUtf8)
}

/// Checks the rules and returns an archive error.
pub fn validate(name: &[u8]) -> Result<&str> {
    check(name).map_err(|p| ArchiveError::invalid(p.text()))
}

/// Unicode Normalization Form C.
pub fn nfc(name: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc()
        .normalize(name)
        .into_owned()
}

/// Unicode simple case folding, without any locale.
pub fn simple_fold(name: &str) -> String {
    let mapper = icu_casemap::CaseMapperBorrowed::new();
    name.chars().map(|c| mapper.simple_fold(c)).collect()
}

/// The collision key of a name: NFC, then simple case folding. It serves
/// only to detect collisions and never replaces the stored name.
pub fn collision_key(name: &str) -> String {
    simple_fold(&nfc(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules() {
        assert!(check(b"file.txt").is_ok());
        assert_eq!(check(b""), Err(NameProblem::Empty));
        assert_eq!(check(b"a/b"), Err(NameProblem::Slash));
        assert_eq!(check(b".."), Err(NameProblem::DotOrDotDot));
        assert_eq!(check(b"a\0"), Err(NameProblem::Nul));
        assert_eq!(check(&[0xff]), Err(NameProblem::NotUtf8));
        assert_eq!(check(&[b'a'; 256]), Err(NameProblem::TooLong));
        assert!(check(&[b'a'; 255]).is_ok());
    }

    #[test]
    fn keys() {
        assert_eq!(collision_key("file.txt"), collision_key("FILE.txt"));
        assert_eq!(collision_key("caf\u{e9}"), collision_key("cafe\u{301}"));
        assert_ne!(
            collision_key("Test\u{ff1a}1.jpg"),
            collision_key("Test:1.jpg")
        );
        // Simple folding uses no locale: dotted capital I folds to itself
        // and dotless i stays distinct from i.
        assert_ne!(collision_key("\u{131}"), collision_key("i"));
        assert_eq!(collision_key("I"), collision_key("i"));
    }
}
