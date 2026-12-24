//! The separate rooms on a disk of the server. Needs
//! DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::fs;

use common::*;
use drive_archive::Id;
use drive_client::media::IMAGE_PREVIEWS;
use drive_remote::media_job;

fn rooms(w: &mut World, lines: &str) {
    w.service.stop();
    change_config(
        w,
        "id = \"local-1\"\n",
        &format!("id = \"local-1\"\n{lines}\n"),
    );
    w.service.restart("");
}

fn used(w: &World, s: &drive_client::Session, kind: &str) -> u64 {
    let c = device_store(w, s).coverage(s.state.vault()).unwrap();
    let q = c.targets[0].quotas.iter().find(|q| q.kind == kind);
    q.expect("the room").used_bytes
}

#[test]
fn unfinished_uploads_have_a_room_of_their_own() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    rooms(&mut w, "staging_bytes = 550000\ndata_bytes = 900000");
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    let before = used(&w, &s, "data");
    // One upload begins and rests with a part stored, another still fits.
    let first = Id::random();
    let session = dev.start_upload(vault, first, &[200_000, 200_000]).unwrap();
    let session = Id::parse_hex(&session.session_id).unwrap();
    // Too large for ever, and only too large for now, are told apart.
    let e = dev
        .start_upload(vault, Id::random(), &[600_000])
        .unwrap_err();
    assert!(e.message.contains("storageFull"), "{}", e.message);
    let e = dev
        .start_upload(vault, Id::random(), &[200_000])
        .unwrap_err();
    assert!(e.message.contains("unfinished uploads"), "{}", e.message);
    // Files that fit are not held up, and they leave the room again.
    add_file(&mut s, "small.bin", &sample(50_000, "small"));
    assert_eq!(used(&w, &s, "staging"), 0);
    assert!(used(&w, &s, "data") > before + 50_000);
    dev.cancel_upload(session, first).unwrap();
    add_file(&mut s, "a.bin", &sample(400_000, "a"));
    // The room for files is a limit too, and changes without files go on.
    let e = s
        .stage_bytes(&sample(450_000, "b"), 0, "b.bin")
        .unwrap_err();
    assert!(e.message.contains("storageFull"), "{}", e.message);
    s.mkdir("/still").unwrap();
}

#[test]
fn uploads_that_start_at_once_share_the_room() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    rooms(&mut w, "staging_bytes = 500000");
    let (s, _kit, vault) = new_vault(&w);
    let all: Vec<_> = (0..6).map(|_| device_store(&w, &s)).collect();
    let began = std::thread::scope(|scope| {
        let asked: Vec<_> = all
            .iter()
            .map(|d| scope.spawn(|| d.start_upload(vault, Id::random(), &[200_000]).is_ok()))
            .collect();
        asked
            .into_iter()
            .filter_map(|a| a.join().ok())
            .filter(|ok| *ok)
            .count()
    });
    assert_eq!(began, 2);
}

#[test]
fn a_second_disk_keeps_to_its_room_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let second = dir.path().join("second");
    let more = format!(
        "[[targets]]\nkind = \"server-local\"\nid = \"second\"\nroot = \"{}\"\nreplica = true\n\
         data_bytes = 300000\n",
        second.display()
    );
    let Some(w) = World::with_targets(&more) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    add_file(&mut s, "a.bin", &sample(200_000, "a"));

    until("the first file is copied", || {
        device_store(&w, &s).coverage(vault).unwrap().targets[1].lag == 0
    });
    add_file(&mut s, "b.bin", &sample(200_000, "b"));
    let t = until_ok("the reason", || {
        let t = device_store(&w, &s).coverage(vault).unwrap().targets[1].clone();
        match &t.last_error {
            Some(e) if e.contains("room for files") => Ok(t),
            _ => Err(format!("{t:?}")),
        }
    });
    assert_eq!(t.pending_objects, 1);
    assert!(t.quotas[0].used_bytes <= 300_000);
    assert!(fs::exists(&second).unwrap());
}

#[test]
fn previews_never_take_the_room_of_files() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    rooms(&mut w, "cache_bytes = 5000");
    let (mut s, _kit, vault) = new_vault(&w);
    add_file(&mut s, "a.jpg", &sample(50_000, "a"));
    let version = s.catalog.nodes[&s.resolve("/a.jpg").unwrap()].versions[0].clone();
    let preview = |bytes: usize| {
        let content = drive_archive::model::SidecarContent {
            content_type: "image/jpeg".into(),
            width: 10,
            height: 10,
            payload: sample(bytes, "preview"),
        };
        let key = media_job(&version, IMAGE_PREVIEWS).key();
        let record = s.seal_sidecar(&version, IMAGE_PREVIEWS, "thumbnail", key, &content);
        device_store(&w, &s).publish_sidecars(vault, vec![record])
    };
    preview(1000).unwrap();
    let kept = used(&w, &s, "cache");
    assert!((1000..5000).contains(&kept), "{kept}");
    let e = preview(6000).unwrap_err();
    assert!(e.message.contains("cacheFull"), "{}", e.message);
    assert_eq!(used(&w, &s, "cache"), kept);
}
