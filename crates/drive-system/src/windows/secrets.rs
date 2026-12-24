//! The Credential Manager.

use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
use windows_sys::Win32::Security::Credentials::{
    CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_GENERIC,
};

use super::{done, text};

fn known(e: io::Error) -> io::Error {
    match e.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
        true => io::ErrorKind::NotFound.into(),
        false => e,
    }
}

/// Keeps a secret for this user on this computer.
pub fn put(name: &str, comment: &str, secret: &[u8]) -> io::Result<()> {
    let (mut name, mut comment, mut user) = (text(name), text(comment), text("drive"));
    // SAFETY: every pointer is to something that lives through the call, and
    // the call only reads.
    unsafe {
        let mut c: CREDENTIALW = std::mem::zeroed();
        c.Type = CRED_TYPE_GENERIC;
        c.Persist = CRED_PERSIST_LOCAL_MACHINE;
        c.TargetName = name.as_mut_ptr();
        c.Comment = comment.as_mut_ptr();
        c.UserName = user.as_mut_ptr();
        c.CredentialBlobSize = secret.len() as u32;
        c.CredentialBlob = secret.as_ptr().cast_mut();
        done(CredWriteW(&c, 0))
    }
}

pub fn get(name: &str) -> io::Result<Vec<u8>> {
    let name = text(name);
    let mut c: *mut CREDENTIALW = null_mut();
    // SAFETY: the structure is freed once, after its contents were copied.
    unsafe {
        done(CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut c)).map_err(known)?;
        let len = (*c).CredentialBlobSize as usize;
        let secret = match len {
            0 => Vec::new(),
            n => std::slice::from_raw_parts((*c).CredentialBlob, n).to_vec(),
        };
        if len > 0 {
            std::ptr::write_bytes((*c).CredentialBlob, 0, len);
        }
        CredFree(c.cast());
        Ok(secret)
    }
}

pub fn delete(name: &str) -> io::Result<()> {
    let name = text(name);
    // SAFETY: the name ends with a zero.
    done(unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) }).map_err(known)
}

/// Whether secrets can be kept here: the answer to a question for nothing.
pub fn usable() -> bool {
    match get("Drive/nothing has this name") {
        Ok(_) => true,
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_kept_and_forgotten() {
        let name = format!("Drive/test {}", std::process::id());
        assert!(usable());
        assert_eq!(get(&name).unwrap_err().kind(), io::ErrorKind::NotFound);
        put(&name, "a test", b"one").unwrap();
        put(&name, "a test", b"two \0 and more").unwrap();
        assert_eq!(get(&name).unwrap(), b"two \0 and more");
        delete(&name).unwrap();
        assert_eq!(get(&name).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(delete(&name).unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}
