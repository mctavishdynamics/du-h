//! The programs that Windows starts when this user signs in.

use std::io;
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
};

use super::{code, from_wide, text};

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key is open and closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

fn open() -> io::Result<Key> {
    let path = text(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let mut key = null_mut();
    let access = KEY_QUERY_VALUE | KEY_SET_VALUE;
    let (none, plain) = (null_mut(), REG_OPTION_NON_VOLATILE);
    // SAFETY: the path ends with a zero; the owner closes the key.
    code(unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            0,
            none,
            plain,
            access,
            none.cast(),
            &mut key,
            none.cast(),
        )
    })?;
    Ok(Key(key))
}

/// A word of a command line, as programs of Windows take it apart.
pub fn quoted(word: &str) -> String {
    if !word.is_empty() && !word.contains([' ', '\t', '"', '\n', '\u{b}']) {
        return word.into();
    }
    let (mut out, mut slashes) = (String::from("\""), 0);
    for c in word.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes + 1));
                slashes = 0;
            }
            _ => slashes = 0,
        }
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', slashes));
    out.push('"');
    out
}

pub(crate) fn set(name: &str, program: &Path, args: &[&str]) -> io::Result<()> {
    let program = program.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    // Quotes even without a space: nothing else may be found by the start.
    let mut line = format!("\"{program}\"");
    for a in args {
        line += &format!(" {}", quoted(a));
    }
    let (key, name, line) = (open()?, text(name), text(&line));
    let size = size_of_val(&line[..]) as u32;
    // SAFETY: both texts end with a zero, and the size is the one in bytes.
    code(unsafe { RegSetValueExW(key.0, name.as_ptr(), 0, REG_SZ, line.as_ptr().cast(), size) })
}

pub(crate) fn remove(name: &str) -> io::Result<()> {
    let (key, name) = (open()?, text(name));
    // SAFETY: the name ends with a zero.
    match unsafe { RegDeleteValueW(key.0, name.as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        e => code(e),
    }
}

pub(crate) fn get(name: &str) -> io::Result<Option<String>> {
    let (key, name) = (open()?, text(name));
    let mut value = [0u16; 4096];
    let mut size = size_of_val(&value) as u32 - 2;
    let at = value.as_mut_ptr().cast();
    // SAFETY: it writes at most `size` bytes, so a zero stays at the end.
    let r =
        unsafe { RegQueryValueExW(key.0, name.as_ptr(), null_mut(), null_mut(), at, &mut size) };
    match r {
        ERROR_FILE_NOT_FOUND => Ok(None),
        e => code(e).map(|()| Some(from_wide(&value))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_is_set_and_removed() {
        let name = format!("Drive test {}", std::process::id());
        assert_eq!(get(&name).unwrap(), None);
        let program = Path::new(r"C:\Program Files\Drive\drive.exe");
        set(&name, program, &["daemon", "a b"]).unwrap();
        let line = get(&name).unwrap().unwrap();
        assert_eq!(line, r#""C:\Program Files\Drive\drive.exe" daemon "a b""#);
        remove(&name).unwrap();
        remove(&name).unwrap();
        assert_eq!(get(&name).unwrap(), None);
    }

    #[test]
    fn a_word_stays_one_word() {
        assert_eq!(quoted("a"), "a");
        assert_eq!(quoted(""), "\"\"");
        assert_eq!(quoted(r"a b\"), r#""a b\\""#);
        assert_eq!(quoted(r#"a\"b"#), r#""a\\\"b""#);
    }
}
