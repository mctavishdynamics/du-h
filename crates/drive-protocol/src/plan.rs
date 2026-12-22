//! The deletion plan: the only way an object is deleted. An owner device
//! computes, at a committed revision, the exact replica locators that no
//! retained version needs, and signs the plan; the service runs it first as
//! a dry run, and a restricted executor deletes only after the deletion
//! grace and a fresh revalidation.
//!
//! Encoding, with the field encoding of the archive format:
//! 1 vault id (id), 2 plan id (id), 3 revision number (u64), 4 revision
//! digest (digest), 5 signer device (id), 6 creation time (u64), 7 reason
//! (text), 8 locators: each 1 target id (text), 2 key (text), 3 ciphertext
//! length (u64), 4 ciphertext digest (digest) (list of body). The signature
//! is Ed25519 by the signer device over `"drive-deletion-plan:v1" || 0x00 ||
//! encoded plan`.

use drive_archive::crypto::{self, SigningKey};
use drive_archive::encoding::{decode, Encoder};
use drive_archive::{ArchiveError, Digest, Id};

pub const CONTEXT: &[u8] = b"drive-deletion-plan:v1\0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Locator {
    pub target_id: String,
    pub key: String,
    pub length: u64,
    pub digest: Digest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeletionPlan {
    pub vault_id: Id,
    pub plan_id: Id,
    pub number: u64,
    pub revision_digest: Digest,
    pub signer_device: Id,
    pub created_at: u64,
    pub reason: String,
    pub locators: Vec<Locator>,
}

impl DeletionPlan {
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.bytes(1, &self.vault_id.0)
            .bytes(2, &self.plan_id.0)
            .u64(3, self.number)
            .bytes(4, &self.revision_digest.0)
            .bytes(5, &self.signer_device.0)
            .u64(6, self.created_at)
            .text(7, &self.reason)
            .list(
                8,
                self.locators.iter().map(|l| {
                    let mut le = Encoder::new();
                    le.text(1, &l.target_id)
                        .text(2, &l.key)
                        .u64(3, l.length)
                        .bytes(4, &l.digest.0);
                    le.finish()
                }),
            );
        e.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ArchiveError> {
        let f = decode(bytes, "deletion plan")?;
        f.check_known(&[1, 2, 3, 4, 5, 6, 7, 8])?;
        let mut locators = Vec::new();
        for item in f.list(8)? {
            let l = f.nested(item, "locator")?;
            l.check_known(&[1, 2, 3, 4])?;
            locators.push(Locator {
                target_id: l.text(1)?.to_string(),
                key: l.text(2)?.to_string(),
                length: l.u64(3)?,
                digest: l.digest(4)?,
            });
        }
        Ok(Self {
            vault_id: f.id(1)?,
            plan_id: f.id(2)?,
            number: f.u64(3)?,
            revision_digest: f.digest(4)?,
            signer_device: f.id(5)?,
            created_at: f.u64(6)?,
            reason: f.text(7)?.to_string(),
            locators,
        })
    }

    fn message(encoded: &[u8]) -> Vec<u8> {
        let mut m = CONTEXT.to_vec();
        m.extend_from_slice(encoded);
        m
    }

    /// The encoded plan and its signature.
    pub fn sign(&self, device: &SigningKey) -> (Vec<u8>, [u8; 64]) {
        let encoded = self.encode();
        let sig = device.sign(&Self::message(&encoded));
        (encoded, sig)
    }

    /// Checks the signature with a key.
    pub fn verify(encoded: &[u8], signature: &[u8], key: &[u8; 32]) -> Result<(), ArchiveError> {
        let sig: [u8; 64] = signature
            .try_into()
            .map_err(|_| ArchiveError::malformed("a plan signature is 64 bytes"))?;
        crypto::verify(key, &Self::message(encoded), &sig)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_signature() {
        let key = SigningKey::generate();
        let plan = DeletionPlan {
            vault_id: Id::random(),
            plan_id: Id::random(),
            number: 7,
            revision_digest: Digest::of(b"r"),
            signer_device: Id::random(),
            created_at: 1,
            reason: "purged versions".into(),
            locators: vec![Locator {
                target_id: "primary".into(),
                key: "archive/objects/a/b".into(),
                length: 10,
                digest: Digest::of(b"x"),
            }],
        };
        let (bytes, sig) = plan.sign(&key);
        assert_eq!(DeletionPlan::decode(&bytes).unwrap(), plan);
        DeletionPlan::verify(&bytes, &sig, &key.public()).unwrap();
        let mut bad = bytes.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(DeletionPlan::verify(&bad, &sig, &key.public()).is_err());
    }
}
