//! Processing jobs. The service brokers opaque jobs: it sees their
//! identifiers, scope, state and lease holders, never the kind, recipe or
//! input. The details are encrypted for the scope access key and signed by
//! the creating device.
//!
//! Details, with the field encoding of the archive format: 1 vault id (id),
//! 2 job key (digest), 3 creator device (id), 4 creation time (u64), 5
//! encrypted spec: age ciphertext for the scope access key of the spec body
//! (bytes). The spec body: 1 source version id (id), 2 source manifest
//! digest (digest), 3 recipe (text), 4 recipe version (u64), 5 output roles
//! (list of text). The signature is Ed25519 by the creator over
//! `"drive-job-details:v1" || 0x00 || encoded details`.

use drive_archive::crypto::{self, Identity, Recipient, SigningKey};
use drive_archive::encoding::{decode, Encoder};
use drive_archive::{ArchiveError, Digest, Id};

pub const CONTEXT: &[u8] = b"drive-job-details:v1\0";

/// What a job asks for. Executors build every decoder invocation
/// themselves from a fixed set of recipes; a spec holds no command, path
/// or URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobSpec {
    pub source_version: Id,
    pub source_manifest: Digest,
    pub recipe: String,
    pub recipe_version: u64,
    pub roles: Vec<String>,
}

impl JobSpec {
    /// The stable key: from the input version, the recipe and the output
    /// roles, never from a plaintext hash. Creating it twice gives one job.
    pub fn key(&self) -> Digest {
        let mut h = blake3::Hasher::new_derive_key("drive job key v1");
        h.update(&self.source_version.0);
        h.update(self.recipe.as_bytes());
        h.update(&[0]);
        for r in &self.roles {
            h.update(r.as_bytes());
            h.update(&[0]);
        }
        Digest(*h.finalize().as_bytes())
    }

    fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.bytes(1, &self.source_version.0)
            .bytes(2, &self.source_manifest.0)
            .text(3, &self.recipe)
            .u64(4, self.recipe_version)
            .list(5, self.roles.iter().map(|r| r.as_bytes().to_vec()));
        e.finish()
    }

    fn decode(bytes: &[u8]) -> Result<Self, ArchiveError> {
        let f = decode(bytes, "job spec")?;
        f.check_known(&[1, 2, 3, 4, 5])?;
        let roles = f
            .list(5)?
            .into_iter()
            .map(|r| {
                std::str::from_utf8(r)
                    .map(str::to_string)
                    .map_err(|_| ArchiveError::malformed("a role is not UTF-8"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            source_version: f.id(1)?,
            source_manifest: f.digest(2)?,
            recipe: f.text(3)?.to_string(),
            recipe_version: f.u64(4)?,
            roles,
        })
    }
}

/// The signed, encrypted details of a job.
#[derive(Clone, Debug)]
pub struct JobDetails {
    pub vault_id: Id,
    pub job_key: Digest,
    pub creator: Id,
    pub created_at: u64,
    pub sealed: Vec<u8>,
}

impl JobDetails {
    pub fn create(
        vault_id: Id,
        creator: Id,
        created_at: u64,
        spec: &JobSpec,
        scope_access: &Recipient,
    ) -> Self {
        Self {
            vault_id,
            job_key: spec.key(),
            creator,
            created_at,
            sealed: crypto::seal(&spec.encode(), &[scope_access]),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.bytes(1, &self.vault_id.0)
            .bytes(2, &self.job_key.0)
            .bytes(3, &self.creator.0)
            .u64(4, self.created_at)
            .bytes(5, &self.sealed);
        e.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ArchiveError> {
        let f = decode(bytes, "job details")?;
        f.check_known(&[1, 2, 3, 4, 5])?;
        Ok(Self {
            vault_id: f.id(1)?,
            job_key: f.digest(2)?,
            creator: f.id(3)?,
            created_at: f.u64(4)?,
            sealed: f.bytes(5)?.to_vec(),
        })
    }

    fn message(encoded: &[u8]) -> Vec<u8> {
        let mut m = CONTEXT.to_vec();
        m.extend_from_slice(encoded);
        m
    }

    pub fn sign(&self, creator: &SigningKey) -> (Vec<u8>, [u8; 64]) {
        let encoded = self.encode();
        let sig = creator.sign(&Self::message(&encoded));
        (encoded, sig)
    }

    pub fn verify(encoded: &[u8], signature: &[u8], key: &[u8; 32]) -> Result<(), ArchiveError> {
        let sig: [u8; 64] = signature
            .try_into()
            .map_err(|_| ArchiveError::malformed("a job signature is 64 bytes"))?;
        crypto::verify(key, &Self::message(encoded), &sig)
    }

    /// Decrypts the spec and checks that it is the job of its key.
    pub fn open(&self, scope_access: &Identity) -> Result<JobSpec, ArchiveError> {
        self.open_any(&[scope_access])
    }

    /// Opens the details with the keys of several access epochs.
    pub fn open_any(&self, scope_access: &[&Identity]) -> Result<JobSpec, ArchiveError> {
        let spec = JobSpec::decode(&crypto::open(&self.sealed, scope_access, 1 << 20)?)?;
        if spec.key() != self.job_key {
            return Err(ArchiveError::invalid("the job spec does not match its key"));
        }
        Ok(spec)
    }
}
