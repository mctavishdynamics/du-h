//! The download of the recovery readers, at its fixed address.

mod common;

use common::*;

#[test]
fn the_recovery_readers_are_served_at_a_fixed_address() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("web");
    std::fs::create_dir_all(root.join("download")).unwrap();
    std::fs::write(root.join("index.html"), "<!doctype html>the page").unwrap();
    let zip = b"PK\x03\x04 the readers".repeat(1000);
    std::fs::write(root.join("download/recovery-reader.zip"), &zip).unwrap();
    let web = format!(
        "[web]\nroot = \"{}\"\npublic_url = \"{{url}}\"\nclient_id = \"drive-web\"\nclient_secret = \"web secret\"\n",
        root.display()
    );
    let Some(w) = World::configured("", &web) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let get = |path: &str| {
        ureq::get(&format!("{}{path}", w.service.url))
            .call()
            .map_err(Box::new)
    };

    // Without a session: a person who lost everything has none.
    let answer = get("/download/recovery-reader.zip").unwrap();
    assert_eq!(answer.content_type(), "application/zip");
    let mut got = Vec::new();
    std::io::Read::read_to_end(&mut answer.into_reader(), &mut got).unwrap();
    assert_eq!(got, zip);

    // Other names give the page, but never below /download.
    assert!(get("/files/some-folder").is_ok());
    for path in ["/download/recovery-reader.zip.sha256", "/download/"] {
        assert!(
            matches!(get(path), Err(e) if matches!(*e, ureq::Error::Status(404, _))),
            "{path} gives something"
        );
    }
}
