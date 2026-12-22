//! Reading a vault with only a recovery kit and read access to storage.
//! Native clients run the standalone reader for the kit round trip; the
//! browser, which cannot start another program, runs this code, which uses
//! only the kit and the objects and none of the device state. Both open the
//! vault with [`drive_archive::recover::open`], so they report the same
//! findings.

use drive_archive::archive::Archive;
use drive_archive::catalog::VersionEntry;
use drive_archive::kit::Kit;
use drive_archive::recover::{self, Finding, Opened, Options};
use drive_archive::source::Source;
use drive_archive::{ArchiveError, Digest};

use crate::Result;

/// The name of a finding, as pages and reports show it.
pub fn finding_name(f: Finding) -> &'static str {
    match f {
        Finding::WrongKey => "wrong-key",
        Finding::InsufficientAccess => "insufficient-access",
        Finding::UnsupportedFormat => "unsupported-format",
        Finding::MissingObjects => "missing-objects",
        Finding::MissingRevision => "missing-revision",
        Finding::DamagedCiphertext => "damaged-ciphertext",
        Finding::ConflictingHistories => "conflicting-histories",
    }
}

/// Opens a vault with a kit and refuses it on any finding.
pub fn open_clean(kit: Kit, sources: Vec<Box<dyn Source>>) -> Result<Opened> {
    let describe = |items: &[(Finding, String)]| {
        items
            .iter()
            .map(|(f, r)| format!("{}: {r}", finding_name(*f)))
            .collect::<Vec<_>>()
            .join("; ")
    };
    let opened = recover::open(kit, sources, &Options::default())
        .map_err(|f| ArchiveError::invalid(describe(&f.items)))?;
    if !opened.findings.items.is_empty() {
        return Err(ArchiveError::invalid(describe(&opened.findings.items)));
    }
    Ok(opened)
}

/// Reads every byte of a version and checks every segment and the
/// whole-file digest.
pub fn read_version(r: &Opened, version: &VersionEntry) -> Result<Vec<u8>> {
    let m = r
        .archive
        .manifest(&version.manifest_digest, &r.history, version.revision)?;
    let key = r.archive.version_key(m, &r.keyring)?;
    let secret = m.manifest.open_secret(&key)?;
    let mut out = Vec::with_capacity(secret.size as usize);
    for (segment, segment_secret) in m.manifest.segments.iter().zip(&secret.segments) {
        let fetched = r.archive.fetch_segment(segment);
        let Some(bytes) = fetched.bytes else {
            return Err(match fetched.damaged.first() {
                Some((source, why)) => ArchiveError::auth(format!(
                    "segment {} is damaged in {source}: {why}",
                    segment.object_id
                )),
                None => {
                    ArchiveError::missing(format!("segment {} is in no source", segment.object_id))
                }
            });
        };
        let plain = Archive::open_segment(&bytes, segment, segment_secret, &key)?;
        out.extend_from_slice(&plain);
    }
    if out.len() as u64 != secret.size || Digest::of(&out) != secret.file_digest {
        return Err(ArchiveError::auth(
            "the version does not match its whole-file digest",
        ));
    }
    Ok(out)
}

/// The kit round trip: opens the vault with the kit alone and reads the
/// current version at `path`, which must equal `expected`.
pub fn round_trip(
    kit: Kit,
    sources: Vec<Box<dyn Source>>,
    path: &str,
    expected: &[u8],
) -> Result<()> {
    let r = open_clean(kit, sources).map_err(|e| e.context("the reader round trip failed"))?;
    let id = r
        .catalog
        .lookup(path)
        .ok_or_else(|| ArchiveError::missing(format!("the kit does not show {path}")))?;
    let version = r.catalog.nodes[&id]
        .current_version()
        .ok_or_else(|| ArchiveError::missing(format!("{path} has no version")))?;
    let bytes = read_version(&r, version)?;
    if bytes != expected {
        return Err(ArchiveError::invalid(
            "the reader round trip read other bytes than the probe",
        ));
    }
    Ok(())
}
