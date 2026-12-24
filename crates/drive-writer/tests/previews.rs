//! Pictures that an older recipe drew: they show until newer ones exist, and
//! those that it got wrong are made again.

use std::fs;
use std::path::Path;

use drive_archive::model::SidecarContent;
use drive_archive::Digest;
use drive_client::media::{outdated, Recipe, IMAGE_PREVIEWS};
use drive_writer::create_vault;
use drive_writer::upload::NativeUpload;

#[test]
fn an_older_picture_shows_until_a_newer_one_exists() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("previews");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let created = create_vault(&dir.join("store"), "test").unwrap();
    let mut s = drive_writer::open(&dir.join("store"), created.state).unwrap();
    fs::write(dir.join("logo.png"), b"a picture").unwrap();
    s.upload(&dir.join("logo.png"), "/").unwrap();
    let id = s.catalog.lookup("/logo.png").unwrap();
    let v = s.catalog.nodes[&id].current_version().unwrap().clone();
    let seal = |version, payload: &[u8]| {
        let recipe = Recipe {
            version,
            ..IMAGE_PREVIEWS
        };
        let content = SidecarContent {
            content_type: "image/webp".into(),
            width: 8,
            height: 8,
            payload: payload.to_vec(),
        };
        s.seal_sidecar(&v, recipe, "preview", Digest::of(b"job"), &content)
    };
    let old = seal(1, b"black");
    let (o, c) = s
        .best_sidecar(std::slice::from_ref(&old), &v, "preview")
        .unwrap();
    assert_eq!(c.payload, b"black");
    assert!(outdated(b"logo.png", &o.sidecar));
    // A photo has no transparent parts, so its pictures stay.
    assert!(!outdated(b"photo.JPG", &o.sidecar));
    let new = seal(IMAGE_PREVIEWS.version, b"white");
    let (o, c) = s.best_sidecar(&[new, old], &v, "preview").unwrap();
    assert_eq!(c.payload, b"white");
    assert!(!outdated(b"logo.png", &o.sidecar));
    assert!(s.best_sidecar(&[seal(0, b"none")], &v, "preview").is_none());
    // What a later client makes with a recipe that this one does not know
    // changes nothing here, also in a role that it knows.
    let later = Recipe {
        id: "video-hologram",
        ..IMAGE_PREVIEWS
    };
    let content = SidecarContent {
        content_type: "image/webp".into(),
        width: 8,
        height: 8,
        payload: b"later".to_vec(),
    };
    let later = s.seal_sidecar(&v, later, "preview", Digest::of(b"job"), &content);
    assert!(s.check_sidecar(&later, &v).is_err());
    let known = seal(IMAGE_PREVIEWS.version, b"known");
    let (_, c) = s.best_sidecar(&[later, known], &v, "preview").unwrap();
    assert_eq!(c.payload, b"known");
}
