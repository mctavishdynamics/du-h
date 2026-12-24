//! The provisional preview of a file that is still being uploaded
//! (MediaSidecar.provisional, VideoPlayback): who sees it, what ends it, and
//! what a device that lies or a service that lies can make of it. Needs
//! DRIVE_TEST_DATABASE_URL, bubblewrap and FFmpeg.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use common::*;
use drive_archive::catalog::VersionEntry;
use drive_archive::model::{caps, Sidecar, SidecarContent, UPLOAD_PREVIEW};
use drive_archive::{Digest, Id};
use drive_client::media::IMAGE_PREVIEWS;
use drive_client::pending::Pending;
use drive_client::Session;
use drive_remote::RemoteStore;

fn jpeg() -> Vec<u8> {
    [&[0xff, 0xd8, 0xff][..], &[7; 500]].concat()
}

fn pending(s: &Session, operation: Id, name: &str) -> Pending {
    Pending {
        operation,
        version: Id::random(),
        folder: s.state.root(),
        name: name.into(),
        size: 1000,
        device: s.state.device(),
        width: 320,
        height: 200,
        jpeg: jpeg(),
    }
}

fn session(remote: &RemoteStore, vault: Id, operation: Id) -> Id {
    let info = remote.start_upload(vault, operation, &[1000]).unwrap();
    Id::parse_hex(&info.session_id).unwrap()
}

/// A provisional sidecar with fields of the caller's choice.
fn forged(
    s: &Session,
    version: Id,
    manifest: Digest,
    recipe: &str,
    role: &str,
    provisional: bool,
) -> Vec<u8> {
    Sidecar::create(
        s.state.vault(),
        version,
        manifest,
        recipe,
        if recipe == UPLOAD_PREVIEW { 1 } else { 2 },
        role,
        provisional,
        s.state.device(),
        clock(),
        Digest::of(b"job"),
        s.state.access_epoch,
        &s.keys.scope_access.recipient(),
        &SidecarContent {
            content_type: "image/jpeg".into(),
            width: 1,
            height: 1,
            payload: jpeg(),
        },
    )
    .seal(&s.keys.device)
}

fn first_version(s: &Session) -> VersionEntry {
    let mut all = s.catalog.nodes.values();
    all.find_map(|n| n.versions.first()).unwrap().clone()
}

#[test]
fn a_provisional_preview_ends_with_its_upload_and_is_for_no_version() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let remote = device_store(&w, &s);
    let operation = Id::random();
    let upload = session(&remote, vault, operation);
    let p = pending(&s, operation, "beach secret.jpg");
    let record = s.seal_pending(&p).unwrap();
    remote.put_pending(upload, record.clone()).unwrap();
    let listed = || remote.pending_previews(vault).unwrap();
    assert_eq!(s.pending_in(&listed(), s.state.root()), vec![p.clone()]);
    assert!(s.pending_in(&listed(), Id::random()).is_empty());
    assert!(!contains(&record, b"beach secret"));

    // It is bound to this upload: not to another one, no other recipe, and
    // never without the mark.
    let other = Id::random();
    let second = session(&remote, vault, other);
    let here = Sidecar::pending_binding(other);
    for bad in [
        record.clone(),
        forged(&s, p.version, here, UPLOAD_PREVIEW, UPLOAD_PREVIEW, false),
        forged(&s, p.version, here, IMAGE_PREVIEWS.id, "thumbnail", true),
    ] {
        let e = remote.put_pending(second, bad).unwrap_err();
        assert!(e.message.contains("not the provisional one"), "{e}");
    }
    assert_eq!(listed().len(), 1);

    // A saved version: neither the service nor a client takes a provisional
    // record for its preview, also when it names the version and manifest.
    add_file(&mut s, "saved.jpg", b"saved");
    let v = first_version(&s);
    for (recipe, role) in [
        (IMAGE_PREVIEWS.id, "thumbnail"),
        (UPLOAD_PREVIEW, UPLOAD_PREVIEW),
    ] {
        let bad = forged(&s, v.version_id, v.manifest_digest, recipe, role, true);
        assert!(remote.publish_sidecars(vault, vec![bad.clone()]).is_err());
        assert!(s.check_sidecar(&bad, &v).is_err());
        assert!(s
            .best_sidecar(std::slice::from_ref(&bad), &v, role)
            .is_none());
        assert!(s.open_pending(&bad).is_err());
    }
    // Even without the mark the recipe is none of a version.
    let bad = forged(
        &s,
        v.version_id,
        v.manifest_digest,
        UPLOAD_PREVIEW,
        UPLOAD_PREVIEW,
        false,
    );
    assert!(s.check_sidecar(&bad, &v).is_err());
    // A service that keeps the record after the version is saved.
    let mut late = pending(&s, operation, "saved.jpg");
    late.version = v.version_id;
    let late = s.seal_pending(&late).unwrap();
    assert!(s.open_pending(&late).unwrap_err().message.contains("saved"));

    // A cancel, a fence, an expiry and a commit each drop it at once, and
    // nothing comes after.
    remote.cancel_upload(upload, operation).unwrap();
    assert!(listed().is_empty());
    assert_eq!(
        query(&w, "SELECT count(*)::text FROM pending_previews"),
        "0"
    );
    assert!(remote.put_pending(upload, record).is_err());
    for state in ["fenced", "expired", "committed"] {
        let operation = Id::random();
        let upload = session(&remote, vault, operation);
        let record = s.seal_pending(&pending(&s, operation, "a.jpg")).unwrap();
        remote.put_pending(upload, record).unwrap();
        assert_eq!(listed().len(), 1);
        w.sql(&format!(
            "UPDATE upload_sessions SET state = '{state}' WHERE session_id = '\\x{}'",
            upload.hex()
        ));
        assert_eq!(
            query(&w, "SELECT count(*)::text FROM pending_previews"),
            "0"
        );
    }
    // The device itself drops the one of an upload that failed.
    let record = s.seal_pending(&pending(&s, other, "a.jpg")).unwrap();
    remote.put_pending(second, record).unwrap();
    remote.discard_pending(second).unwrap();
    assert!(listed().is_empty());
}

#[test]
fn a_provisional_preview_of_a_worker_or_a_revoked_device_is_not_shown() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _kit, vault) = new_vault(&w);
    let all = caps::READ | caps::DERIVE | caps::CONTRIBUTE;
    let mut other = join(&w, &mut owner, all);
    let mut worker = join(&w, &mut owner, caps::READ | caps::DERIVE);
    let mut plain = join(&w, &mut owner, caps::READ | caps::CONTRIBUTE);
    for s in [&mut other, &mut worker, &mut plain] {
        s.refresh().unwrap();
    }
    owner.refresh().unwrap();

    let operation = Id::random();
    let theirs = device_store(&w, &other);
    let upload = session(&theirs, vault, operation);
    let record = other
        .seal_pending(&pending(&other, operation, "a.jpg"))
        .unwrap();
    theirs.put_pending(upload, record.clone()).unwrap();
    assert_eq!(
        owner
            .pending_in(std::slice::from_ref(&record), owner.state.root())
            .len(),
        1
    );

    // A worker uploads nothing, and one that may not derive makes none.
    for s in [&worker, &plain] {
        let bad = s.seal_pending(&pending(s, operation, "b.jpg")).unwrap();
        assert!(owner.open_pending(&bad).is_err());
        // Nor may another device put one on this upload.
        assert!(device_store(&w, s).put_pending(upload, bad).is_err());
    }
    let own = Id::random();
    let store = device_store(&w, &plain);
    let bad = plain.seal_pending(&pending(&plain, own, "b.jpg")).unwrap();
    let e = store
        .put_pending(session(&store, vault, own), bad)
        .unwrap_err();
    assert!(e.message.contains("derive"), "{e}");

    // After the revocation the service has dropped it, takes no other, and
    // a client refuses the record that it saw before.
    owner.revoke_device(other.state.device()).unwrap();
    let mine = device_store(&w, &owner);
    assert!(mine.pending_previews(vault).unwrap().is_empty());
    assert!(theirs.put_pending(upload, record.clone()).is_err());
    let e = owner.open_pending(&record).unwrap_err();
    assert!(e.message.contains("revoked"), "{e}");
}

/// The programs: a slow upload shows on another device before it is saved,
/// marked, and no more once it is saved, canceled or failed.
#[test]
fn an_upload_shows_a_marked_preview_while_it_runs() {
    if !Path::new("/usr/bin/bwrap").exists() || !Path::new("/usr/bin/ffmpeg").exists() {
        skip("bubblewrap or FFmpeg is missing");
        return;
    }
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let desk = Desk::with(&w, &[("DRIVE_TEST_EARLY_MS", "0")]);
    let picture = |name: &str| {
        let p = desk.dir.join(name);
        let st = Command::new("/usr/bin/ffmpeg")
            .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i"])
            .args([
                "nullsrc=s=1600x1200,geq=random(1)*255:128:128",
                "-frames:v",
                "1",
            ])
            .arg(&p)
            .status()
            .unwrap();
        assert!(st.success());
        assert!(fs::metadata(&p).unwrap().len() > 1_000_000);
        p.display().to_string()
    };
    let limit = |rate: &str| desk.ok(&["limit", "--upload", rate]);
    let saved = || {
        let r = desk.ok(&["ls", "/"]);
        let all = r["entries"].as_array().unwrap().iter();
        all.map(|e| e["name"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let shown = || {
        desk.ok(&["ls", "--uploading", "/"])["uploading"]
            .as_array()
            .unwrap()
            .clone()
    };
    let start = |name: &str| {
        let r = desk.ok(&["upload", &picture(name), "/"]);
        until(&format!("the preview of {name}"), || shown().len() == 1);
        let u = shown()[0].clone();
        assert_eq!(
            (&u["name"], &u["provisional"]),
            (&name.into(), &true.into())
        );
        assert!(u["data"].as_str().unwrap().starts_with("/9j/"), "{u}");
        assert!(saved().iter().all(|n| n != name));
        r["job"].as_i64().unwrap()
    };

    limit("100K");
    let job = start("saved.png");
    limit("none");
    desk.wait(job, "complete");
    assert!(shown().is_empty());
    assert_eq!(saved(), ["saved.png"]);

    limit("100K");
    let job = start("canceled.png");
    desk.ok(&["cancel", &job.to_string()]);
    until("the end of it", || shown().is_empty());

    let job = start("failed.png");
    fs::write(desk.dir.join("failed.png"), b"another file").unwrap();
    limit("none");
    desk.wait(job, "blocked");
    until("the end of it", || shown().is_empty());
    assert_eq!(saved(), ["saved.png"]);
}
