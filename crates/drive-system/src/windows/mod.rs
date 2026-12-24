//! What only Windows has.

pub mod access;
pub mod at;
pub mod file;
pub mod job;
pub mod pipe;
pub mod run_key;
pub mod sandbox;
pub mod secrets;
pub mod session;
pub mod tcp;

use std::io;
use std::path::Path;

/// A path for a call of the system, also when it is long.
pub fn wide(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let path = std::path::absolute(path)?;
    let text: Vec<u16> = path.as_os_str().encode_wide().collect();
    if text.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let starts = |s: &str| text.starts_with(&s.encode_utf16().collect::<Vec<_>>());
    let (head, rest) = match () {
        _ if starts(r"\\?\") || starts(r"\\.\") => ("", &text[..]),
        _ if starts(r"\\") => (r"\\?\UNC", &text[1..]),
        _ => (r"\\?\", &text[..]),
    };
    Ok(head
        .encode_utf16()
        .chain(rest.iter().copied())
        .chain([0])
        .collect())
}

/// Whether this is Wine and not Windows. Tests say so where Wine does less,
/// and nothing is ever allowed for it.
pub fn is_wine() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let ntdll = text("ntdll.dll");
    // SAFETY: both names end with a zero, and ntdll is always loaded.
    unsafe {
        let ntdll = GetModuleHandleW(ntdll.as_ptr());
        GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()).is_some()
    }
}

/// A text for a call of the system.
pub fn text(s: &str) -> Vec<u16> {
    s.encode_utf16().filter(|c| *c != 0).chain([0]).collect()
}

/// The text up to its zero.
pub(crate) fn from_wide(s: &[u16]) -> String {
    let end = s.iter().position(|c| *c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

/// The answer of a call that gives zero when it fails.
pub(crate) fn done(ok: i32) -> io::Result<()> {
    match ok {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// The answer of a call that gives the error itself.
pub(crate) fn code(error: u32) -> io::Result<()> {
    match error {
        0 => Ok(()),
        e => Err(io::Error::from_raw_os_error(e as i32)),
    }
}

/// `C:\a` for `\\?\C:\a`, unless a name in it means something else then.
pub(crate) fn without_prefix(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let short = path.to_str()?.strip_prefix(r"\\?\")?;
    let (drive, rest) = short.split_at_checked(3)?;
    let plain = drive.as_bytes()[0].is_ascii_alphabetic()
        && drive.ends_with(r":\")
        && (rest.is_empty() || rest.split('\\').all(|n| at::name_problem(n).is_none()));
    plain.then(|| short.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_loses_its_prefix_only_when_it_stays_the_same() {
        let short = |p: &str| without_prefix(p.as_ref()).map(|p| p.display().to_string());
        assert_eq!(short(r"\\?\C:\a b\c").as_deref(), Some(r"C:\a b\c"));
        assert_eq!(short(r"\\?\C:\").as_deref(), Some(r"C:\"));
        assert_eq!(short(r"\\?\C:\a.\c"), None);
        assert_eq!(short(r"\\?\C:\con"), None);
        assert_eq!(short(r"\\?\UNC\a\b"), None);
        assert_eq!(short(r"C:\a"), None);
    }

    #[test]
    fn a_path_becomes_one_without_a_limit() {
        let of = |p: &str| from_wide(&wide(Path::new(p)).unwrap());
        assert_eq!(of(r"C:\a\b"), r"\\?\C:\a\b");
        assert_eq!(of(r"C:/a/../b"), r"\\?\C:\b");
        assert_eq!(of(r"\\server\share\x"), r"\\?\UNC\server\share\x");
        assert_eq!(of(r"\\?\C:\a."), r"\\?\C:\a.");
        assert_eq!(of(r"\\.\pipe\x"), r"\\.\pipe\x");
    }
}
