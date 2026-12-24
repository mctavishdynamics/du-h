//! The record kinds and their bodies. Tag numbers here are normative; the
//! format document lists them in the same order.

use crate::crypto::{self, Identity, Recipient, SigningKey};
use crate::encoding::{self, decode, Encoder, Fields};
use crate::error::{ArchiveError, Result};
use crate::record::{self, Frame, RecordType};
use crate::{Digest, Id};

/// The capabilities of a grant, as bits.
pub mod caps {
    pub const READ: u64 = 1;
    pub const CONTRIBUTE: u64 = 2;
    pub const MANAGE: u64 = 4;
    pub const DERIVE: u64 = 8;
    pub const VERIFY: u64 = 16;
    pub const ALL: u64 = READ | CONTRIBUTE | MANAGE | DERIVE | VERIFY;

    pub fn names(bits: u64) -> String {
        let mut out = Vec::new();
        for (bit, name) in [
            (READ, "read"),
            (CONTRIBUTE, "contribute"),
            (MANAGE, "manage"),
            (DERIVE, "derive"),
            (VERIFY, "verify"),
        ] {
            if bits & bit != 0 {
                out.push(name);
            }
        }
        out.join(",")
    }
}

/// Who an envelope wraps a key for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecipientKind {
    /// The recovery recipient of a recovery epoch.
    Recovery = 1,
    /// The scope access key of a scope and access epoch.
    ScopeAccess = 2,
}

impl RecipientKind {
    fn from_u64(value: u64) -> Result<Self> {
        match value {
            1 => Ok(Self::Recovery),
            2 => Ok(Self::ScopeAccess),
            other => Err(ArchiveError::unsupported(format!(
                "unknown envelope recipient kind {other}"
            ))),
        }
    }
}

/// A key wrapped for one recipient.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    pub recipient_kind: RecipientKind,
    /// The recovery epoch, or the access epoch of the scope access key.
    pub recipient_epoch: u64,
    /// age ciphertext of the identity text of the wrapped key.
    pub ciphertext: Vec<u8>,
}

impl Envelope {
    pub fn wrap(key: &Identity, kind: RecipientKind, epoch: u64, recipient: &Recipient) -> Self {
        Self {
            recipient_kind: kind,
            recipient_epoch: epoch,
            ciphertext: crypto::seal(&key.secret_bytes(), &[recipient]),
        }
    }

    pub fn unwrap(&self, identity: &Identity) -> Result<Identity> {
        let text = crypto::open(&self.ciphertext, &[identity], 1024)?;
        let text = std::str::from_utf8(&text)
            .map_err(|_| ArchiveError::malformed("envelope plaintext is not UTF-8"))?;
        Identity::parse(text)
    }

    fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.u64(1, self.recipient_kind as u64)
            .u64(2, self.recipient_epoch)
            .bytes(3, &self.ciphertext);
        e.finish()
    }

    fn decode(f: &Fields) -> Result<Self> {
        f.check_known(&[1, 2, 3])?;
        Ok(Self {
            recipient_kind: RecipientKind::from_u64(f.u64(1)?)?,
            recipient_epoch: f.u64(2)?,
            ciphertext: f.bytes(3)?.to_vec(),
        })
    }
}

// ---------------------------------------------------------------------------
// Bootstrap

/// The record at the discovery prefix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bootstrap {
    pub vault_id: Id,
    pub trust_anchor: [u8; 32],
    pub recovery_recipient: String,
    pub recovery_epoch: u64,
    pub archive_format: u64,
    pub first_revision_id: Id,
    pub name_key_version: String,
    pub created_at: u64,
}

impl Bootstrap {
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.bytes(1, &self.vault_id.0)
            .bytes(2, &self.trust_anchor)
            .text(3, &self.recovery_recipient)
            .u64(4, self.recovery_epoch)
            .u64(5, self.archive_format)
            .bytes(6, &self.first_revision_id.0)
            .text(7, &self.name_key_version)
            .u64(8, self.created_at);
        e.finish()
    }

    pub fn seal(&self, owner: &SigningKey) -> Vec<u8> {
        record::seal(RecordType::Bootstrap, &self.encode(), &[owner])
    }

    /// Decodes and verifies a bootstrap record against its own trust anchor.
    /// The caller compares the anchor with the kit.
    pub fn open(bytes: &[u8]) -> Result<(Self, Digest)> {
        let frame = record::parse(bytes)?;
        expect_type(&frame, RecordType::Bootstrap)?;
        let f = decode(frame.body, "bootstrap")?;
        f.check_known(&[1, 2, 3, 4, 5, 6, 7, 8])?;
        let boot = Self {
            vault_id: f.id(1)?,
            trust_anchor: f.key32(2)?,
            recovery_recipient: f.text(3)?.to_string(),
            recovery_epoch: f.u64(4)?,
            archive_format: f.u64(5)?,
            first_revision_id: f.id(6)?,
            name_key_version: f.text(7)?.to_string(),
            created_at: f.u64(8)?,
        };
        if frame.signatures.len() != 1 {
            return Err(ArchiveError::malformed(
                "bootstrap must carry exactly one signature",
            ));
        }
        frame.verify_by(&boot.trust_anchor)?;
        Recipient::parse(&boot.recovery_recipient)?;
        Ok((boot, frame.digest))
    }
}

fn expect_type(frame: &Frame, wanted: RecordType) -> Result<()> {
    if frame.record_type != wanted {
        return Err(ArchiveError::malformed(format!(
            "expected a {} record, found a {} record",
            wanted.name(),
            frame.record_type.name()
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Authority entries

/// A grant of a scope and capabilities to one device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub vault_id: Id,
    pub grant_id: Id,
    pub device_id: Id,
    pub device_signing_key: [u8; 32],
    pub device_unwrap_recipient: String,
    pub scope_id: Id,
    pub capabilities: u64,
    pub access_epoch: u64,
    /// The last revision at which the grant is valid, or 0 for none.
    pub expiry_revision: u64,
    /// The last second at which the grant is valid, or 0 for none.
    pub expiry_time: u64,
    /// The device label, encrypted for the catalog key of the vault scope.
    pub label: Vec<u8>,
}

/// One authority change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthorityChange {
    Grant(Grant),
    Revocation {
        vault_id: Id,
        grant_id: Id,
    },
    RecoveryPin {
        vault_id: Id,
        recovery_epoch: u64,
        recipient: String,
    },
    SuccessorOwnerKey {
        vault_id: Id,
        key: [u8; 32],
    },
    WitnessKey {
        vault_id: Id,
        key: [u8; 32],
    },
    WitnessPolicy {
        vault_id: Id,
        tolerated_malicious: u64,
        threshold: u64,
    },
}

impl AuthorityChange {
    pub fn kind(&self) -> u64 {
        match self {
            Self::Grant(_) => 1,
            Self::Revocation { .. } => 2,
            Self::RecoveryPin { .. } => 3,
            Self::SuccessorOwnerKey { .. } => 4,
            Self::WitnessKey { .. } => 5,
            Self::WitnessPolicy { .. } => 6,
        }
    }

    pub fn kind_name(kind: u64) -> &'static str {
        match kind {
            1 => "grant",
            2 => "revocation",
            3 => "recovery-pin",
            4 => "successor-owner-key",
            5 => "witness-key",
            6 => "witness-policy",
            _ => "unknown",
        }
    }

    pub fn vault_id(&self) -> Id {
        match self {
            Self::Grant(g) => g.vault_id,
            Self::Revocation { vault_id, .. }
            | Self::RecoveryPin { vault_id, .. }
            | Self::SuccessorOwnerKey { vault_id, .. }
            | Self::WitnessKey { vault_id, .. }
            | Self::WitnessPolicy { vault_id, .. } => *vault_id,
        }
    }

    fn encode_content(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        match self {
            Self::Grant(g) => {
                e.bytes(1, &g.vault_id.0)
                    .bytes(2, &g.grant_id.0)
                    .bytes(3, &g.device_id.0)
                    .bytes(4, &g.device_signing_key)
                    .text(5, &g.device_unwrap_recipient)
                    .bytes(6, &g.scope_id.0)
                    .u64(7, g.capabilities)
                    .u64(8, g.access_epoch)
                    .u64(9, g.expiry_revision)
                    .u64(10, g.expiry_time)
                    .bytes(11, &g.label);
            }
            Self::Revocation { vault_id, grant_id } => {
                e.bytes(1, &vault_id.0).bytes(2, &grant_id.0);
            }
            Self::RecoveryPin {
                vault_id,
                recovery_epoch,
                recipient,
            } => {
                e.bytes(1, &vault_id.0)
                    .u64(2, *recovery_epoch)
                    .text(3, recipient);
            }
            Self::SuccessorOwnerKey { vault_id, key } | Self::WitnessKey { vault_id, key } => {
                e.bytes(1, &vault_id.0).bytes(2, key);
            }
            Self::WitnessPolicy {
                vault_id,
                tolerated_malicious,
                threshold,
            } => {
                e.bytes(1, &vault_id.0)
                    .u64(2, *tolerated_malicious)
                    .u64(3, *threshold);
            }
        }
        e.finish()
    }

    fn decode_content(kind: u64, bytes: &[u8]) -> Result<Self> {
        let f = decode(bytes, "authority content")?;
        Ok(match kind {
            1 => {
                f.check_known(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11])?;
                let grant = Grant {
                    vault_id: f.id(1)?,
                    grant_id: f.id(2)?,
                    device_id: f.id(3)?,
                    device_signing_key: f.key32(4)?,
                    device_unwrap_recipient: f.text(5)?.to_string(),
                    scope_id: f.id(6)?,
                    capabilities: f.u64(7)?,
                    access_epoch: f.u64(8)?,
                    expiry_revision: f.u64(9)?,
                    expiry_time: f.u64(10)?,
                    label: f.bytes(11)?.to_vec(),
                };
                Self::Grant(grant)
            }
            2 => {
                f.check_known(&[1, 2])?;
                Self::Revocation {
                    vault_id: f.id(1)?,
                    grant_id: f.id(2)?,
                }
            }
            3 => {
                f.check_known(&[1, 2, 3])?;
                Self::RecoveryPin {
                    vault_id: f.id(1)?,
                    recovery_epoch: f.u64(2)?,
                    recipient: f.text(3)?.to_string(),
                }
            }
            4 => {
                f.check_known(&[1, 2])?;
                Self::SuccessorOwnerKey {
                    vault_id: f.id(1)?,
                    key: f.key32(2)?,
                }
            }
            5 => {
                f.check_known(&[1, 2])?;
                Self::WitnessKey {
                    vault_id: f.id(1)?,
                    key: f.key32(2)?,
                }
            }
            6 => {
                f.check_known(&[1, 2, 3])?;
                Self::WitnessPolicy {
                    vault_id: f.id(1)?,
                    tolerated_malicious: f.u64(2)?,
                    threshold: f.u64(3)?,
                }
            }
            other => {
                return Err(ArchiveError::unsupported(format!(
                    "unknown authority kind {other}"
                )))
            }
        })
    }

    fn message(kind: u64, content: &[u8]) -> Vec<u8> {
        let mut msg = format!("drive-archive:authority:{}", Self::kind_name(kind)).into_bytes();
        msg.push(0);
        msg.extend_from_slice(content);
        msg
    }
}

/// An authority change with the owner signature over it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedAuthority {
    pub change: AuthorityChange,
    pub signer_key: [u8; 32],
    pub signature: [u8; 64],
    content: Vec<u8>,
}

impl SignedAuthority {
    pub fn sign(change: AuthorityChange, owner: &SigningKey) -> Self {
        let content = change.encode_content();
        let signature = owner.sign(&AuthorityChange::message(change.kind(), &content));
        Self {
            change,
            signer_key: owner.public(),
            signature,
            content,
        }
    }

    /// Checks the owner signature. The caller checks that the signer key is
    /// the owner key that is valid at that point of the history.
    pub fn verify(&self) -> Result<()> {
        crypto::verify(
            &self.signer_key,
            &AuthorityChange::message(self.change.kind(), &self.content),
            &self.signature,
        )
        .map_err(|e| {
            e.context(format!(
                "{} entry",
                AuthorityChange::kind_name(self.change.kind())
            ))
        })
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.u64(1, self.change.kind())
            .bytes(2, &self.content)
            .bytes(3, &self.signer_key)
            .bytes(4, &self.signature);
        e.finish()
    }

    pub(crate) fn decode(f: &Fields) -> Result<Self> {
        f.check_known(&[1, 2, 3, 4])?;
        let kind = f.u64(1)?;
        let content = f.bytes(2)?.to_vec();
        let change = AuthorityChange::decode_content(kind, &content)?;
        let sig = f.bytes(4)?;
        let signature: [u8; 64] = sig
            .try_into()
            .map_err(|_| ArchiveError::malformed("authority signature is not 64 bytes"))?;
        Ok(Self {
            change,
            signer_key: f.key32(3)?,
            signature,
            content,
        })
    }
}

// ---------------------------------------------------------------------------
// Catalog revision

/// A catalog key wrapped for one recipient.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogKeyEnvelope {
    pub scope_id: Id,
    pub access_epoch: u64,
    pub envelope: Envelope,
}

/// A declared continuation after a lost head or a fork.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Continuation {
    pub abandoned_number: u64,
    pub abandoned_digest: Digest,
}

/// The public header of a catalog revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    pub vault_id: Id,
    pub revision_id: Id,
    pub number: u64,
    pub predecessor: Digest,
    pub operation_ids: Vec<Id>,
    /// The reservation of the service, or the zero identifier when a client
    /// wrote the revision without a service.
    pub reservation_id: Id,
    pub signer_device: Id,
    pub scope_id: Id,
    pub access_epoch: u64,
    pub recovery_epoch: u64,
    pub manifest_digests: Vec<Digest>,
    pub authority: Vec<SignedAuthority>,
    pub catalog_keys: Vec<CatalogKeyEnvelope>,
    pub continuation: Option<Continuation>,
    pub created_at: u64,
    /// age ciphertext of the encoded [`RevisionBody`] for the catalog key of
    /// the scope and access epoch.
    pub body: Vec<u8>,
}

/// A verified-frame view of a revision record.
#[derive(Clone, Debug)]
pub struct OpenedRevision {
    pub revision: Revision,
    pub digest: Digest,
    pub signer_key: [u8; 32],
}

impl Revision {
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.bytes(1, &self.vault_id.0)
            .bytes(2, &self.revision_id.0)
            .u64(3, self.number)
            .bytes(4, &self.predecessor.0)
            .list(5, self.operation_ids.iter().map(|id| id.0))
            .bytes(6, &self.reservation_id.0)
            .bytes(7, &self.signer_device.0)
            .bytes(8, &self.scope_id.0)
            .u64(9, self.access_epoch)
            .u64(10, self.recovery_epoch)
            .list(11, self.manifest_digests.iter().map(|d| d.0))
            .list(12, self.authority.iter().map(|a| a.encode()))
            .list(
                13,
                self.catalog_keys.iter().map(|k| {
                    let mut e = Encoder::new();
                    e.bytes(1, &k.scope_id.0)
                        .u64(2, k.access_epoch)
                        .bytes(3, &k.envelope.encode());
                    e.finish()
                }),
            );
        if let Some(c) = &self.continuation {
            let mut ce = Encoder::new();
            ce.u64(1, c.abandoned_number)
                .bytes(2, &c.abandoned_digest.0);
            e.nested(14, &ce);
        }
        e.u64(15, self.created_at).bytes(16, &self.body);
        e.finish()
    }

    pub fn seal(&self, device: &SigningKey) -> Vec<u8> {
        record::seal(RecordType::Revision, &self.encode(), &[device])
    }

    /// Decodes a revision and checks that its one signature verifies. The
    /// caller checks that the signer key belongs to the signer device.
    pub fn open(bytes: &[u8]) -> Result<OpenedRevision> {
        Self::open_as(bytes, |f| f.verify(0))
    }

    /// Opens bytes whose signature this device verified before, and which
    /// nobody else can have changed since.
    pub(crate) fn reopen(bytes: &[u8]) -> Result<OpenedRevision> {
        Self::open_as(bytes, |f| Ok(f.signatures[0].public_key))
    }

    fn open_as(
        bytes: &[u8],
        signer: impl FnOnce(&record::Frame) -> Result<[u8; 32]>,
    ) -> Result<OpenedRevision> {
        let frame = record::parse(bytes)?;
        expect_type(&frame, RecordType::Revision)?;
        if frame.signatures.len() != 1 {
            return Err(ArchiveError::malformed(
                "revision must carry exactly one signature",
            ));
        }
        let revision = Self::decode(frame.body)?;
        let signer_key = signer(&frame)?;
        Ok(OpenedRevision {
            revision,
            digest: frame.digest,
            signer_key,
        })
    }

    /// Decodes without checking the signature, for diagnostics.
    pub fn decode(body: &[u8]) -> Result<Self> {
        let f = decode(body, "revision")?;
        f.check_known(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16])?;
        let authority = f
            .list(12)?
            .iter()
            .map(|item| SignedAuthority::decode(&f.nested(item, "authority entry")?))
            .collect::<Result<Vec<_>>>()?;
        let catalog_keys = f
            .list(13)?
            .iter()
            .map(|item| {
                let k = f.nested(item, "catalog key envelope")?;
                k.check_known(&[1, 2, 3])?;
                Ok(CatalogKeyEnvelope {
                    scope_id: k.id(1)?,
                    access_epoch: k.u64(2)?,
                    envelope: Envelope::decode(&k.nested_field(3, "envelope")?)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let continuation = match f.get(14) {
            None => None,
            Some(_) => {
                let c = f.nested_field(14, "continuation")?;
                c.check_known(&[1, 2])?;
                Some(Continuation {
                    abandoned_number: c.u64(1)?,
                    abandoned_digest: c.digest(2)?,
                })
            }
        };
        let number = f.u64(3)?;
        if number == 0 {
            return Err(ArchiveError::malformed("revision number 0"));
        }
        Ok(Self {
            vault_id: f.id(1)?,
            revision_id: f.id(2)?,
            number,
            predecessor: f.digest(4)?,
            operation_ids: encoding::ids(&f.list(5)?)?,
            reservation_id: f.id(6)?,
            signer_device: f.id(7)?,
            scope_id: f.id(8)?,
            access_epoch: f.u64(9)?,
            recovery_epoch: f.u64(10)?,
            manifest_digests: encoding::digests(&f.list(11)?)?,
            authority,
            catalog_keys,
            continuation,
            created_at: f.u64(15)?,
            body: f.bytes(16)?.to_vec(),
        })
    }
}

/// A storage root that holds a recovery copy. It names no credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageRoot {
    pub target_id: Id,
    /// "s3" or "local".
    pub kind: String,
    /// A hint such as an endpoint with bucket and prefix, or a directory.
    pub location_hint: String,
}

/// The decrypted body of a catalog revision.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RevisionBody {
    pub operations: Vec<Operation>,
    pub storage_roots: Vec<StorageRoot>,
}

/// The kinds of catalog operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKind {
    CreateRoot = 1,
    CreateFolder = 2,
    CreateFile = 3,
    AddVersion = 4,
    Rename = 5,
    Move = 6,
    Trash = 7,
    RestoreFromTrash = 8,
    RestoreVersion = 9,
    Purge = 10,
    SetPlacement = 11,
}

impl OpKind {
    /// The capability that the signer of an operation needs.
    pub fn needs(self) -> u64 {
        match self {
            OpKind::CreateRoot | OpKind::Purge | OpKind::SetPlacement => caps::MANAGE,
            _ => caps::CONTRIBUTE,
        }
    }

    fn from_u64(value: u64) -> Result<Self> {
        Ok(match value {
            1 => Self::CreateRoot,
            2 => Self::CreateFolder,
            3 => Self::CreateFile,
            4 => Self::AddVersion,
            5 => Self::Rename,
            6 => Self::Move,
            7 => Self::Trash,
            8 => Self::RestoreFromTrash,
            9 => Self::RestoreVersion,
            10 => Self::Purge,
            11 => Self::SetPlacement,
            other => {
                return Err(ArchiveError::unsupported(format!(
                    "unknown catalog operation {other}"
                )))
            }
        })
    }
}

/// Node flag: the node is in the reserved system area.
pub const FLAG_SYSTEM: u64 = 1;

/// One catalog operation. Fields that an operation kind does not use are
/// absent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation {
    pub kind: OpKind,
    pub node_id: Id,
    pub parent_id: Option<Id>,
    /// The exact name bytes.
    pub name: Option<Vec<u8>>,
    pub version_id: Option<Id>,
    pub manifest_digest: Option<Digest>,
    /// Source modification time of a folder, in nanoseconds since the Unix
    /// epoch.
    pub mtime_ns: Option<i64>,
    pub flags: u64,
    pub placement: Option<Vec<u8>>,
}

impl Operation {
    pub fn new(kind: OpKind, node_id: Id) -> Self {
        Self {
            kind,
            node_id,
            parent_id: None,
            name: None,
            version_id: None,
            manifest_digest: None,
            mtime_ns: None,
            flags: 0,
            placement: None,
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.u64(1, self.kind as u64).bytes(2, &self.node_id.0);
        if let Some(p) = &self.parent_id {
            e.bytes(3, &p.0);
        }
        if let Some(n) = &self.name {
            e.bytes(4, n);
        }
        if let Some(v) = &self.version_id {
            e.bytes(5, &v.0);
        }
        if let Some(d) = &self.manifest_digest {
            e.bytes(6, &d.0);
        }
        if let Some(t) = self.mtime_ns {
            e.i64(7, t);
        }
        e.u64(8, self.flags);
        if let Some(p) = &self.placement {
            e.bytes(9, p);
        }
        e.finish()
    }

    fn decode(f: &Fields) -> Result<Self> {
        f.check_known(&[1, 2, 3, 4, 5, 6, 7, 8, 9])?;
        Ok(Self {
            kind: OpKind::from_u64(f.u64(1)?)?,
            node_id: f.id(2)?,
            parent_id: f.opt_id(3)?,
            name: f.get(4).map(|n| n.to_vec()),
            version_id: f.opt_id(5)?,
            manifest_digest: f.opt_digest(6)?,
            mtime_ns: f.opt_i64(7)?,
            flags: f.u64(8)?,
            placement: f.get(9).map(|p| p.to_vec()),
        })
    }
}

impl RevisionBody {
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.list(1, self.operations.iter().map(|o| o.encode())).list(
            2,
            self.storage_roots.iter().map(|r| {
                let mut e = Encoder::new();
                e.bytes(1, &r.target_id.0)
                    .text(2, &r.kind)
                    .text(3, &r.location_hint);
                e.finish()
            }),
        );
        e.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let f = decode(bytes, "revision body")?;
        f.check_known(&[1, 2])?;
        let operations = f
            .list(1)?
            .iter()
            .map(|item| Operation::decode(&f.nested(item, "operation")?))
            .collect::<Result<Vec<_>>>()?;
        let storage_roots = f
            .opt_list(2)?
            .iter()
            .map(|item| {
                let r = f.nested(item, "storage root")?;
                r.check_known(&[1, 2, 3])?;
                Ok(StorageRoot {
                    target_id: r.id(1)?,
                    kind: r.text(2)?.to_string(),
                    location_hint: r.text(3)?.to_string(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            operations,
            storage_roots,
        })
    }
}

// ---------------------------------------------------------------------------
// Version manifest

/// The public description of one segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentRef {
    pub object_id: Id,
    pub ciphertext_length: u64,
    pub ciphertext_digest: Digest,
}

/// The secret description of one segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentSecret {
    pub plaintext_length: u64,
    pub plaintext_digest: Digest,
}

/// The public part of a version manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub vault_id: Id,
    pub version_id: Id,
    pub signer_device: Id,
    pub scope_id: Id,
    pub access_epoch: u64,
    pub recovery_epoch: u64,
    pub segments: Vec<SegmentRef>,
    pub key_envelopes: Vec<Envelope>,
    pub algorithms: String,
    /// age ciphertext of the encoded [`ManifestSecret`] for the version key.
    pub secret: Vec<u8>,
}

/// The encrypted part of a version manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestSecret {
    pub segments: Vec<SegmentSecret>,
    pub size: u64,
    pub file_digest: Digest,
    pub window_bytes: u64,
    /// One 32-byte BLAKE3 digest per window of plaintext, concatenated.
    pub window_hashes: Vec<u8>,
    pub mtime_ns: i64,
    pub content_type: String,
}

/// The smallest and largest window size that a reader accepts.
pub const MIN_WINDOW_BYTES: u64 = 4096;
pub const MAX_WINDOW_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct OpenedManifest {
    pub manifest: Manifest,
    pub digest: Digest,
    pub signer_key: [u8; 32],
}

impl Manifest {
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.bytes(1, &self.vault_id.0)
            .bytes(2, &self.version_id.0)
            .bytes(3, &self.signer_device.0)
            .bytes(4, &self.scope_id.0)
            .u64(5, self.access_epoch)
            .u64(6, self.recovery_epoch)
            .list(
                7,
                self.segments.iter().map(|s| {
                    let mut e = Encoder::new();
                    e.bytes(1, &s.object_id.0)
                        .u64(2, s.ciphertext_length)
                        .bytes(3, &s.ciphertext_digest.0);
                    e.finish()
                }),
            )
            .list(8, self.key_envelopes.iter().map(|k| k.encode()))
            .text(9, &self.algorithms)
            .bytes(10, &self.secret);
        e.finish()
    }

    pub fn seal(&self, device: &SigningKey) -> Vec<u8> {
        record::seal(RecordType::Manifest, &self.encode(), &[device])
    }

    pub fn open(bytes: &[u8]) -> Result<OpenedManifest> {
        Self::open_as(bytes, |f| f.verify(0))
    }

    /// As [`Revision::reopen`].
    pub(crate) fn reopen(bytes: &[u8]) -> Result<OpenedManifest> {
        Self::open_as(bytes, |f| Ok(f.signatures[0].public_key))
    }

    fn open_as(
        bytes: &[u8],
        signer: impl FnOnce(&record::Frame) -> Result<[u8; 32]>,
    ) -> Result<OpenedManifest> {
        let frame = record::parse(bytes)?;
        expect_type(&frame, RecordType::Manifest)?;
        if frame.signatures.len() != 1 {
            return Err(ArchiveError::malformed(
                "manifest must carry exactly one signature",
            ));
        }
        let f = decode(frame.body, "manifest")?;
        f.check_known(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10])?;
        let segments = f
            .list(7)?
            .iter()
            .map(|item| {
                let s = f.nested(item, "segment reference")?;
                s.check_known(&[1, 2, 3])?;
                let length = s.u64(2)?;
                if length as usize > crypto::MAX_SEGMENT_CIPHERTEXT + record::HEADER_BYTES + 1 {
                    return Err(ArchiveError::malformed(
                        "segment ciphertext length exceeds the format limit",
                    ));
                }
                Ok(SegmentRef {
                    object_id: s.id(1)?,
                    ciphertext_length: length,
                    ciphertext_digest: s.digest(3)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let key_envelopes = f
            .list(8)?
            .iter()
            .map(|item| Envelope::decode(&f.nested(item, "envelope")?))
            .collect::<Result<Vec<_>>>()?;
        let manifest = Self {
            vault_id: f.id(1)?,
            version_id: f.id(2)?,
            signer_device: f.id(3)?,
            scope_id: f.id(4)?,
            access_epoch: f.u64(5)?,
            recovery_epoch: f.u64(6)?,
            segments,
            key_envelopes,
            algorithms: f.text(9)?.to_string(),
            secret: f.bytes(10)?.to_vec(),
        };
        if manifest.algorithms != crypto::ALGORITHMS {
            return Err(ArchiveError::unsupported(format!(
                "manifest algorithms {} are not known",
                manifest.algorithms
            )));
        }
        let signer_key = signer(&frame)?;
        Ok(OpenedManifest {
            manifest,
            digest: frame.digest,
            signer_key,
        })
    }

    /// Decrypts and checks the secret part with the version key.
    pub fn open_secret(&self, version_key: &Identity) -> Result<ManifestSecret> {
        let plain = crypto::open(
            &self.secret,
            &[version_key],
            crate::encoding::MAX_RECORD_BYTES,
        )?;
        let secret = ManifestSecret::decode(&plain)?;
        if secret.segments.len() != self.segments.len() {
            return Err(ArchiveError::invalid(format!(
                "manifest lists {} segments but describes {}",
                self.segments.len(),
                secret.segments.len()
            )));
        }
        let mut total: u64 = 0;
        for s in &secret.segments {
            if s.plaintext_length as usize > crypto::MAX_SEGMENT_PLAINTEXT {
                return Err(ArchiveError::invalid(
                    "segment plaintext exceeds the format limit",
                ));
            }
            total = total
                .checked_add(s.plaintext_length)
                .ok_or_else(|| ArchiveError::invalid("segment lengths overflow"))?;
        }
        if total != secret.size {
            return Err(ArchiveError::invalid(format!(
                "segment plaintext lengths add up to {total}, the manifest says {}",
                secret.size
            )));
        }
        if secret.size == 0
            && (!secret.segments.is_empty() || secret.file_digest != crate::ids::empty_digest())
        {
            return Err(ArchiveError::invalid(
                "an empty file must have zero segments and the digest of empty input",
            ));
        }
        if secret.size > 0 && secret.segments.iter().any(|s| s.plaintext_length == 0) {
            return Err(ArchiveError::invalid(
                "a segment of a non-empty file is empty",
            ));
        }
        if !(MIN_WINDOW_BYTES..=MAX_WINDOW_BYTES).contains(&secret.window_bytes)
            || !secret.window_bytes.is_power_of_two()
        {
            return Err(ArchiveError::invalid(format!(
                "window size {} is not permitted",
                secret.window_bytes
            )));
        }
        let windows = secret.size.div_ceil(secret.window_bytes);
        if secret.window_hashes.len() as u64 != windows * 32 {
            return Err(ArchiveError::invalid(
                "window hash index does not match the size",
            ));
        }
        Ok(secret)
    }
}

impl ManifestSecret {
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.list(
            1,
            self.segments.iter().map(|s| {
                let mut e = Encoder::new();
                e.u64(1, s.plaintext_length).bytes(2, &s.plaintext_digest.0);
                e.finish()
            }),
        )
        .u64(2, self.size)
        .bytes(3, &self.file_digest.0)
        .u64(4, self.window_bytes)
        .bytes(5, &self.window_hashes)
        .i64(6, self.mtime_ns)
        .text(7, &self.content_type);
        e.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let f = decode(bytes, "manifest secret")?;
        f.check_known(&[1, 2, 3, 4, 5, 6, 7])?;
        let segments = f
            .list(1)?
            .iter()
            .map(|item| {
                let s = f.nested(item, "segment secret")?;
                s.check_known(&[1, 2])?;
                Ok(SegmentSecret {
                    plaintext_length: s.u64(1)?,
                    plaintext_digest: s.digest(2)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            segments,
            size: f.u64(2)?,
            file_digest: f.digest(3)?,
            window_bytes: f.u64(4)?,
            window_hashes: f.bytes(5)?.to_vec(),
            mtime_ns: f.i64(6)?,
            content_type: f.text(7)?.to_string(),
        })
    }
}

// ---------------------------------------------------------------------------
// Data segment

/// Builds a data segment record from age ciphertext.
pub fn segment_record(ciphertext: &[u8]) -> Vec<u8> {
    record::unsigned(RecordType::Segment, ciphertext)
}

/// The largest length of the segment object of `plaintext_len` bytes. The
/// age header of each encryption operation has a random length, so the
/// exact length is known only after encryption.
pub fn segment_object_bound(plaintext_len: u64) -> u64 {
    let chunks = plaintext_len.div_ceil(65536).max(1);
    let frame = record::unsigned(RecordType::Segment, &[]).len() as u64;
    frame + 16 + chunks * 16 + plaintext_len + 65536
}

/// Checks a segment object against its reference and returns the age
/// ciphertext.
pub fn segment_ciphertext<'a>(bytes: &'a [u8], expected: &SegmentRef) -> Result<&'a [u8]> {
    if bytes.len() as u64 != expected.ciphertext_length {
        return Err(ArchiveError::auth(format!(
            "segment object has {} bytes, the manifest says {}",
            bytes.len(),
            expected.ciphertext_length
        )));
    }
    if Digest::of(bytes) != expected.ciphertext_digest {
        return Err(ArchiveError::auth(
            "segment object digest does not match the manifest",
        ));
    }
    let frame = record::parse(bytes)?;
    expect_type(&frame, RecordType::Segment)?;
    if !frame.signatures.is_empty() {
        return Err(ArchiveError::malformed("a segment carries no signature"));
    }
    Ok(frame.body)
}

// ---------------------------------------------------------------------------
// Supplementary key envelope

/// A key wrapped for another recipient after the key's owner record was
/// written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyEnvelopeRecord {
    pub vault_id: Id,
    /// The digest of the manifest or revision that owns the key.
    pub owner_digest: Digest,
    pub envelope: Envelope,
    pub signer_device: Id,
}

impl KeyEnvelopeRecord {
    pub fn seal(&self, device: &SigningKey) -> Vec<u8> {
        let mut e = Encoder::new();
        e.bytes(1, &self.vault_id.0)
            .bytes(2, &self.owner_digest.0)
            .bytes(3, &self.envelope.encode())
            .bytes(4, &self.signer_device.0);
        record::seal(RecordType::Envelope, &e.finish(), &[device])
    }

    pub fn open(bytes: &[u8]) -> Result<(Self, [u8; 32])> {
        let frame = record::parse(bytes)?;
        expect_type(&frame, RecordType::Envelope)?;
        let f = decode(frame.body, "key envelope")?;
        f.check_known(&[1, 2, 3, 4])?;
        let rec = Self {
            vault_id: f.id(1)?,
            owner_digest: f.digest(2)?,
            envelope: Envelope::decode(&f.nested_field(3, "envelope")?)?,
            signer_device: f.id(4)?,
        };
        let key = frame.verify(0)?;
        Ok((rec, key))
    }
}

// ---------------------------------------------------------------------------
// Head checkpoint

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub vault_id: Id,
    pub number: u64,
    pub digest: Digest,
    pub time: u64,
    pub signer_device: Id,
}

#[derive(Clone, Debug)]
pub struct OpenedCheckpoint {
    pub checkpoint: Checkpoint,
    pub signer_key: [u8; 32],
    /// The keys of valid cosignatures after the first signature.
    pub cosigners: Vec<[u8; 32]>,
}

impl Checkpoint {
    pub fn seal(&self, device: &SigningKey) -> Vec<u8> {
        let mut e = Encoder::new();
        e.bytes(1, &self.vault_id.0)
            .u64(2, self.number)
            .bytes(3, &self.digest.0)
            .u64(4, self.time)
            .bytes(5, &self.signer_device.0);
        record::seal(RecordType::Checkpoint, &e.finish(), &[device])
    }

    pub fn open(bytes: &[u8]) -> Result<OpenedCheckpoint> {
        let frame = record::parse(bytes)?;
        expect_type(&frame, RecordType::Checkpoint)?;
        let f = decode(frame.body, "checkpoint")?;
        f.check_known(&[1, 2, 3, 4, 5])?;
        let checkpoint = Self {
            vault_id: f.id(1)?,
            number: f.u64(2)?,
            digest: f.digest(3)?,
            time: f.u64(4)?,
            signer_device: f.id(5)?,
        };
        let signer_key = frame.verify(0)?;
        let mut cosigners = Vec::new();
        for i in 1..frame.signatures.len() {
            if let Ok(key) = frame.verify(i) {
                if !cosigners.contains(&key) {
                    cosigners.push(key);
                }
            }
        }
        Ok(OpenedCheckpoint {
            checkpoint,
            signer_key,
            cosigners,
        })
    }
}

// ---------------------------------------------------------------------------
// Snapshot (type 5)

/// An encrypted image of the whole namespace at revision `number`, signed
/// by an owner device. Version 1 readers verify it against their replay.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub vault_id: Id,
    pub number: u64,
    pub revision_digest: Digest,
    pub signer_device: Id,
    pub created_at: u64,
    pub scope_id: Id,
    pub access_epoch: u64,
    /// Every authority entry of revisions 1..=number, with its revision.
    pub authority: Vec<(u64, SignedAuthority)>,
    /// The manifest digests of the image, ascending, without repeats.
    pub manifest_digests: Vec<Digest>,
    /// age ciphertext of the image body for the catalog key.
    pub image: Vec<u8>,
    /// The catalog key for the recovery recipient. Older snapshots have none.
    pub key_envelope: Option<Envelope>,
}

#[derive(Clone, Debug)]
pub struct OpenedSnapshot {
    pub snapshot: Snapshot,
    pub digest: Digest,
    pub signer_key: [u8; 32],
}

impl Snapshot {
    pub fn authority_entry(number: u64, entry: &SignedAuthority) -> Vec<u8> {
        let mut e = Encoder::new();
        e.u64(1, number).bytes(2, &entry.encode());
        e.finish()
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.bytes(1, &self.vault_id.0)
            .u64(2, self.number)
            .bytes(3, &self.revision_digest.0)
            .bytes(4, &self.signer_device.0)
            .u64(5, self.created_at)
            .bytes(6, &self.scope_id.0)
            .u64(7, self.access_epoch)
            .list(
                8,
                self.authority
                    .iter()
                    .map(|(n, a)| Self::authority_entry(*n, a)),
            )
            .list(9, self.manifest_digests.iter().map(|d| d.0.to_vec()))
            .bytes(10, &self.image);
        // Not critical: readers of older versions ignore it.
        if let Some(env) = &self.key_envelope {
            e.optional_field(11, &env.encode());
        }
        e.finish()
    }

    pub fn seal(&self, device: &SigningKey) -> Vec<u8> {
        record::seal(RecordType::Snapshot, &self.encode(), &[device])
    }

    pub fn open(bytes: &[u8]) -> Result<OpenedSnapshot> {
        let frame = record::parse(bytes)?;
        expect_type(&frame, RecordType::Snapshot)?;
        let f = decode(frame.body, "snapshot")?;
        f.check_known(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11])?;
        let mut authority = Vec::new();
        for item in f.list(8)? {
            let a = f.nested(item, "snapshot authority entry")?;
            a.check_known(&[1, 2])?;
            let entry = SignedAuthority::decode(&a.nested_field(2, "authority entry")?)?;
            authority.push((a.u64(1)?, entry));
        }
        let snapshot = Self {
            vault_id: f.id(1)?,
            number: f.u64(2)?,
            revision_digest: f.digest(3)?,
            signer_device: f.id(4)?,
            created_at: f.u64(5)?,
            scope_id: f.id(6)?,
            access_epoch: f.u64(7)?,
            authority,
            manifest_digests: encoding::digests(&f.list(9)?)?,
            image: f.bytes(10)?.to_vec(),
            key_envelope: match f.get(11) {
                Some(_) => Some(Envelope::decode(&f.nested_field(11, "snapshot envelope")?)?),
                None => None,
            },
        };
        let signer_key = frame.verify(0)?;
        Ok(OpenedSnapshot {
            snapshot,
            digest: frame.digest,
            signer_key,
        })
    }
}

// ---------------------------------------------------------------------------
// Media sidecar (type 8)

/// The decrypted content of a sidecar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidecarContent {
    pub content_type: String,
    pub width: u64,
    pub height: u64,
    pub payload: Vec<u8>,
}

impl SidecarContent {
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.text(1, &self.content_type)
            .u64(2, self.width)
            .u64(3, self.height)
            .bytes(4, &self.payload);
        e.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let f = decode(bytes, "sidecar content")?;
        f.check_known(&[1, 2, 3, 4])?;
        Ok(Self {
            content_type: f.text(1)?.to_string(),
            width: f.u64(2)?,
            height: f.u64(3)?,
            payload: f.bytes(4)?.to_vec(),
        })
    }
}

/// An encrypted derivative of one version (format section 18).
#[derive(Clone, Debug)]
pub struct Sidecar {
    pub vault_id: Id,
    pub sidecar_id: Id,
    pub source_version: Id,
    pub source_manifest: Digest,
    pub recipe: String,
    pub recipe_version: u64,
    pub role: String,
    pub provisional: bool,
    pub signer_device: Id,
    pub created_at: u64,
    pub job_key: Digest,
    pub key_envelopes: Vec<Envelope>,
    pub secret: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct OpenedSidecar {
    pub sidecar: Sidecar,
    pub digest: Digest,
    pub signer_key: [u8; 32],
}

/// The recipe and the role of the preview of a pending upload.
pub const UPLOAD_PREVIEW: &str = "upload-preview";

impl Sidecar {
    /// What a sidecar of a pending upload has in place of the manifest
    /// digest, which does not exist before the upload ends: the digest of a
    /// fixed text and the operation id. No manifest has it.
    pub fn pending_binding(operation: Id) -> Digest {
        Digest::of(&[b"drive-pending-upload:v1".as_slice(), &operation.0].concat())
    }

    /// Encrypts `content` for a fresh rendition key wrapped for the scope
    /// access recipient.
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        vault_id: Id,
        source_version: Id,
        source_manifest: Digest,
        recipe: &str,
        recipe_version: u64,
        role: &str,
        provisional: bool,
        signer_device: Id,
        created_at: u64,
        job_key: Digest,
        access_epoch: u64,
        scope_access: &Recipient,
        content: &SidecarContent,
    ) -> Self {
        let rendition = Identity::generate();
        Self {
            vault_id,
            sidecar_id: Id::random(),
            source_version,
            source_manifest,
            recipe: recipe.into(),
            recipe_version,
            role: role.into(),
            provisional,
            signer_device,
            created_at,
            job_key,
            key_envelopes: vec![Envelope::wrap(
                &rendition,
                RecipientKind::ScopeAccess,
                access_epoch,
                scope_access,
            )],
            secret: crypto::seal(&content.encode(), &[&rendition.recipient()]),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.bytes(1, &self.vault_id.0)
            .bytes(2, &self.sidecar_id.0)
            .bytes(3, &self.source_version.0)
            .bytes(4, &self.source_manifest.0)
            .text(5, &self.recipe)
            .u64(6, self.recipe_version)
            .text(7, &self.role)
            .u64(8, self.provisional as u64)
            .bytes(9, &self.signer_device.0)
            .u64(10, self.created_at)
            .bytes(11, &self.job_key.0)
            .list(12, self.key_envelopes.iter().map(|k| k.encode()))
            .bytes(13, &self.secret);
        e.finish()
    }

    pub fn seal(&self, device: &SigningKey) -> Vec<u8> {
        record::seal(RecordType::Sidecar, &self.encode(), &[device])
    }

    pub fn open(bytes: &[u8]) -> Result<OpenedSidecar> {
        let frame = record::parse(bytes)?;
        expect_type(&frame, RecordType::Sidecar)?;
        let f = decode(frame.body, "sidecar")?;
        f.check_known(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13])?;
        let key_envelopes = f
            .list(12)?
            .iter()
            .map(|item| Envelope::decode(&f.nested(item, "rendition key envelope")?))
            .collect::<Result<Vec<_>>>()?;
        let provisional = match f.u64(8)? {
            0 => false,
            1 => true,
            other => {
                return Err(ArchiveError::malformed(format!(
                    "sidecar provisional flag {other}"
                )))
            }
        };
        let sidecar = Self {
            vault_id: f.id(1)?,
            sidecar_id: f.id(2)?,
            source_version: f.id(3)?,
            source_manifest: f.digest(4)?,
            recipe: f.text(5)?.to_string(),
            recipe_version: f.u64(6)?,
            role: f.text(7)?.to_string(),
            provisional,
            signer_device: f.id(9)?,
            created_at: f.u64(10)?,
            job_key: f.digest(11)?,
            key_envelopes,
            secret: f.bytes(13)?.to_vec(),
        };
        if frame.signatures.len() != 1 {
            return Err(ArchiveError::malformed(
                "a sidecar has exactly one signature",
            ));
        }
        let signer_key = frame.verify(0)?;
        Ok(OpenedSidecar {
            sidecar,
            digest: frame.digest,
            signer_key,
        })
    }

    /// Opens the content with the scope access key.
    pub fn content(&self, scope_access: &Identity) -> Result<SidecarContent> {
        let key = self
            .key_envelopes
            .iter()
            .filter(|e| e.recipient_kind == RecipientKind::ScopeAccess)
            .find_map(|e| e.unwrap(scope_access).ok())
            .ok_or_else(|| ArchiveError::wrong_key("no envelope of the sidecar opens"))?;
        SidecarContent::decode(&crypto::open(
            &self.secret,
            &[&key],
            crate::encoding::MAX_RECORD_BYTES,
        )?)
    }
}
