//! The cryptographic boundary of the format.
//!
//! The container and signature choices are candidates of the format
//! qualification: binary age v1 with X25519 recipients, detached Ed25519
//! signatures and BLAKE3 digests. Every use goes through this module, so a
//! replacement after qualification changes one place.

use std::io::{Read, Write};
use std::str::FromStr;

use age::secrecy::{ExposeSecret, SecretString};
use age::x25519;
use ed25519_dalek::Signer;
use zeroize::Zeroizing;

use crate::error::{ArchiveError, Result};

/// The largest plaintext of one data segment: 32 MiB.
pub const MAX_SEGMENT_PLAINTEXT: usize = 32 * 1024 * 1024;
/// The largest ciphertext of one data segment. The age payload adds 16
/// bytes per 64 KiB chunk, and the header stays far below 64 KiB.
pub const MAX_SEGMENT_CIPHERTEXT: usize =
    MAX_SEGMENT_PLAINTEXT + (MAX_SEGMENT_PLAINTEXT / 65536 + 1) * 16 + 65536;
/// The algorithm identifier string that version 1 writes.
pub const ALGORITHMS: &str = "age-v1-x25519;ed25519;blake3";

/// An Ed25519 signing key.
pub struct SigningKey(ed25519_dalek::SigningKey);

impl SigningKey {
    pub fn generate() -> Self {
        let mut seed = Zeroizing::new([0u8; 32]);
        getrandom::getrandom(seed.as_mut()).expect("operating system randomness");
        Self(ed25519_dalek::SigningKey::from_bytes(&seed))
    }

    pub fn from_seed(seed: &[u8; 32]) -> Self {
        Self(ed25519_dalek::SigningKey::from_bytes(seed))
    }

    pub fn seed(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.0.to_bytes())
    }

    pub fn public(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }

    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.0.sign(message).to_bytes()
    }
}

/// Verifies an Ed25519 signature with the strict rules of the library.
pub fn verify(public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> Result<()> {
    let key = ed25519_dalek::VerifyingKey::from_bytes(public_key)
        .map_err(|_| ArchiveError::auth("signature key is not a valid Ed25519 key"))?;
    // Strict rules (format section 1): the key is a canonical encoding.
    // verify_strict refuses small-order keys and R, and S >= L; a
    // non-canonical R never equals the recomputed one.
    if key.to_edwards().compress().to_bytes() != *public_key {
        return Err(ArchiveError::auth(
            "signature key is not a canonical Ed25519 encoding",
        ));
    }
    let sig = ed25519_dalek::Signature::from_bytes(signature);
    key.verify_strict(message, &sig)
        .map_err(|_| ArchiveError::auth("signature does not verify"))
}

/// An age X25519 identity: the private part of a version key, a catalog
/// key, a scope access key, a device unwrapping key or a recovery
/// recipient.
pub struct Identity(x25519::Identity);

impl Identity {
    pub fn generate() -> Self {
        Self(x25519::Identity::generate())
    }

    pub fn parse(text: &str) -> Result<Self> {
        x25519::Identity::from_str(text.trim())
            .map(Self)
            .map_err(|_| ArchiveError::malformed("not an age X25519 identity"))
    }

    pub fn secret(&self) -> SecretString {
        self.0.to_string()
    }

    /// The identity as text, in a buffer that is cleared on drop.
    pub fn secret_bytes(&self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(self.0.to_string().expose_secret().as_bytes().to_vec())
    }

    pub fn recipient(&self) -> Recipient {
        Recipient(self.0.to_public())
    }

    pub fn clone_identity(&self) -> Self {
        Self::parse(self.0.to_string().expose_secret()).expect("own identity parses")
    }
}

/// An age X25519 recipient.
#[derive(Clone)]
pub struct Recipient(x25519::Recipient);

impl Recipient {
    pub fn parse(text: &str) -> Result<Self> {
        x25519::Recipient::from_str(text.trim())
            .map(Self)
            .map_err(|_| ArchiveError::malformed(format!("not an age X25519 recipient: {text}")))
    }

    pub fn text(&self) -> String {
        self.0.to_string()
    }
}

impl PartialEq for Recipient {
    fn eq(&self, other: &Self) -> bool {
        self.text() == other.text()
    }
}

impl std::fmt::Debug for Recipient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Recipient({})", self.text())
    }
}

/// Encrypts `plaintext` in one fresh age operation for every recipient.
pub fn seal(plaintext: &[u8], recipients: &[&Recipient]) -> Vec<u8> {
    let list: Vec<&dyn age::Recipient> = recipients
        .iter()
        .map(|r| &r.0 as &dyn age::Recipient)
        .collect();
    let encryptor = age::Encryptor::with_recipients(list.into_iter())
        .expect("X25519 recipients are compatible");
    let mut out = Vec::with_capacity(plaintext.len() + 512);
    let mut writer = encryptor.wrap_output(&mut out).expect("writing to memory");
    writer.write_all(plaintext).expect("writing to memory");
    writer.finish().expect("writing to memory");
    out
}

/// Decrypts an age file with one of `identities`, reading at most `limit`
/// plaintext bytes. A wrong key is a wrong key error; a changed or cut
/// ciphertext is an authentication error.
pub fn open(
    ciphertext: &[u8],
    identities: &[&Identity],
    limit: usize,
) -> Result<Zeroizing<Vec<u8>>> {
    let decryptor = age::Decryptor::new_buffered(ciphertext)
        .map_err(|e| ArchiveError::auth(format!("age header does not parse: {e}")))?;
    if decryptor.is_scrypt() {
        return Err(ArchiveError::malformed("unexpected passphrase stanza"));
    }
    let list: Vec<&dyn age::Identity> = identities
        .iter()
        .map(|i| &i.0 as &dyn age::Identity)
        .collect();
    let mut reader = decryptor.decrypt(list.into_iter()).map_err(|e| match e {
        age::DecryptError::NoMatchingKeys => {
            ArchiveError::wrong_key("no key opens this ciphertext")
        }
        other => ArchiveError::auth(format!("age decryption failed: {other}")),
    })?;
    read_bounded(&mut reader, limit)
}

/// The scrypt cost (log N) of everything that a passphrase protects. It is
/// fixed: a cost measured on the machine falls when the machine is busy.
pub const PASSPHRASE_WORK_FACTOR: u8 = 18;

/// Encrypts with a passphrase, for the recovery kit and the local device
/// state, at the cost of [`PASSPHRASE_WORK_FACTOR`]. Only tests give another.
pub fn seal_passphrase(
    plaintext: &[u8],
    passphrase: SecretString,
    work_factor: Option<u8>,
) -> Vec<u8> {
    let mut recipient = age::scrypt::Recipient::new(passphrase);
    recipient.set_work_factor(work_factor.unwrap_or(PASSPHRASE_WORK_FACTOR));
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            .expect("one scrypt recipient");
    let mut out = Vec::new();
    let mut writer = encryptor.wrap_output(&mut out).expect("writing to memory");
    writer.write_all(plaintext).expect("writing to memory");
    writer.finish().expect("writing to memory");
    out
}

/// The most scrypt work, as log2 N, that a reader does for a passphrase: some
/// 15 seconds and 4 GiB. Writers choose about one second.
const MAX_WORK: u8 = 22;

/// Decrypts a passphrase-protected age file. The limit of the work is fixed,
/// so that a busy computer never refuses what an idle one opens.
pub fn open_passphrase(
    ciphertext: &[u8],
    passphrase: SecretString,
    limit: usize,
) -> Result<Zeroizing<Vec<u8>>> {
    let decryptor = age::Decryptor::new_buffered(ciphertext)
        .map_err(|e| ArchiveError::auth(format!("age header does not parse: {e}")))?;
    let mut identity = age::scrypt::Identity::new(passphrase);
    identity.set_max_work_factor(MAX_WORK);
    let mut reader = decryptor
        .decrypt(std::iter::once(&identity as &dyn age::Identity))
        .map_err(|e| match e {
            age::DecryptError::ExcessiveWork { required, .. } => {
                ArchiveError::unsupported(format!(
                    "the passphrase was not tried: this file asks for 2^{required} steps of work, and this program does at most 2^{MAX_WORK}"
                ))
            }
            _ => ArchiveError::wrong_key("the passphrase does not open this file"),
        })?;
    read_bounded(&mut reader, limit)
}

fn read_bounded(reader: &mut impl Read, limit: usize) -> Result<Zeroizing<Vec<u8>>> {
    let mut out = Zeroizing::new(Vec::new());
    let read = reader
        .take(limit as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| ArchiveError::auth(format!("ciphertext does not authenticate: {e}")))?;
    if read > limit {
        return Err(ArchiveError::malformed(format!(
            "plaintext exceeds the limit of {limit} bytes"
        )));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_much_work_is_not_called_a_wrong_passphrase() {
        let pass = || SecretString::from("correct".to_string());
        let sealed = seal_passphrase(b"secret", pass(), Some(18));
        assert_eq!(*open_passphrase(&sealed, pass(), 100).unwrap(), b"secret");
        // The work stands in the header in plain text. Nothing is computed
        // for it, so the test needs no such file.
        let line = sealed.windows(4).position(|w| w == b" 18\n").unwrap();
        for work in [b"23", b"40"] {
            let mut more = sealed.clone();
            more[line + 1..line + 3].copy_from_slice(work);
            let e = open_passphrase(&more, pass(), 100).unwrap_err();
            assert_eq!(e.kind, crate::error::ErrorKind::Unsupported);
            assert!(e.message.contains("was not tried"), "{}", e.message);
        }
        let wrong = SecretString::from("wrong".to_string());
        let e = open_passphrase(&seal_passphrase(b"secret", pass(), Some(10)), wrong, 100);
        assert_eq!(e.unwrap_err().kind, crate::error::ErrorKind::WrongKey);
    }

    #[test]
    fn seal_and_open() {
        let a = Identity::generate();
        let b = Identity::generate();
        let ct = seal(b"hello", &[&a.recipient(), &b.recipient()]);
        assert_eq!(open(&ct, &[&b], 100).unwrap().as_slice(), b"hello");
        let c = Identity::generate();
        assert_eq!(
            open(&ct, &[&c], 100).unwrap_err().kind,
            crate::ErrorKind::WrongKey
        );
        let mut bad = ct.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert_eq!(
            open(&bad, &[&a], 100).unwrap_err().kind,
            crate::ErrorKind::Authentication
        );
        assert!(open(&ct, &[&a], 3).is_err());
    }

    #[test]
    fn signatures() {
        let key = SigningKey::from_seed(&[7; 32]);
        let sig = key.sign(b"msg");
        verify(&key.public(), b"msg", &sig).unwrap();
        assert!(verify(&key.public(), b"msh", &sig).is_err());
    }

    #[test]
    fn strict_signatures_refuse_small_order_and_non_canonical_keys() {
        // The identity point as key and R with S = 0 satisfies the plain
        // equation for every message.
        let mut identity = [0u8; 32];
        identity[0] = 1;
        let mut sig = [0u8; 64];
        sig[..32].copy_from_slice(&identity);
        assert!(verify(&identity, b"any message", &sig).is_err());

        // y = p + 2 non-canonically encodes the point with y = 2, if any;
        // either way the encoding is refused.
        let mut non_canonical = [0xffu8; 32];
        non_canonical[0] = 0xed + 2;
        non_canonical[31] = 0x7f;
        assert!(verify(&non_canonical, b"m", &[0u8; 64]).is_err());
        let mut canonical = [0u8; 32];
        canonical[0] = 2;
        if let Ok(k) = ed25519_dalek::VerifyingKey::from_bytes(&canonical) {
            // The non-canonical form decodes to the same point, yet fails.
            assert_eq!(
                ed25519_dalek::VerifyingKey::from_bytes(&non_canonical)
                    .map(|n| n.to_edwards())
                    .ok(),
                Some(k.to_edwards())
            );
            let e = verify(&non_canonical, b"m", &[0u8; 64]).unwrap_err();
            assert!(e.message.contains("canonical"), "{}", e.message);
        }
    }
}
