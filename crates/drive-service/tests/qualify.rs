//! The tests of a provider and their report. Needs DRIVE_TEST_DATABASE_URL
//! and DRIVE_TEST_S3FS; see `common`. The provider here is a local one, which
//! certifies no other.

mod common;

use std::collections::BTreeMap;
use std::fs;

use common::*;

fn flags(r: &drive_protocol::TargetReport) -> BTreeMap<&str, &str> {
    let all = r.flags.iter();
    all.map(|f| (f.name.as_str(), f.result.as_str())).collect()
}

#[test]
fn a_provider_is_tested_beside_the_service_and_leaves_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        skip("DRIVE_TEST_S3FS is not set");
        return;
    };
    let Some(mut w) = World::with_targets(&s3.target("bucket", "first", "vaults", true)) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    add_file(&mut s, "a.bin", &sample(100_000, "a"));
    let bucket = s3.root.join("first");
    until_ok("the copy", || {
        let t = device_store(&w, &s).coverage(vault).unwrap().targets[1].clone();
        if t.lag == 0 {
            Ok(())
        } else {
            Err(format!("{t:?}"))
        }
    });
    let (disk, copy) = (files(&w.target), files(&bucket));
    let seen = |at: usize| device_store(&w, &s).coverage(vault).unwrap().targets[at].clone();
    assert!(seen(0).report.is_none(), "nothing claims a test");

    let (ok, text) = service_command(&w, &["qualify-target", "local-1"]);
    assert!(ok, "{text}");
    let report = seen(0).report.expect("a report");
    assert!(report.fit && report.at > 1_700_000_000, "{report:?}");
    assert_eq!(report.flags.len(), 12);
    let found = flags(&report);
    assert_eq!(found["ranges"], "yes");
    assert_eq!(found["conditional writes"], "yes");
    assert_eq!(found["CORS"], "no");

    let (_, text) = service_command(&w, &["qualify-target", "bucket"]);
    let report = seen(1).report.expect("a report");
    let found = flags(&report);
    for name in [
        "ranges",
        "pagination",
        "read after write",
        "visibility after a timeout",
    ] {
        assert_eq!(found[name], "yes", "{text}");
    }
    assert_eq!(found["streaming lengths"], "yes", "{text}");
    assert_eq!(found["exact deletion"], "yes", "{text}");
    assert_eq!(found["error mapping"], "yes", "{text}");
    assert_eq!(files(&w.target), disk, "nothing is left on the disk");
    assert_eq!(files(&bucket), copy, "nothing is left in the bucket");
    let (ok, text) = service_command(&w, &["qualify-target", "nowhere"]);
    assert!(!ok && text.contains("names no target nowhere"), "{text}");

    // Another bucket under the same identifier was not tested.
    w.service.stop();
    fs::rename(&bucket, s3.root.join("other")).unwrap();
    change_config(&w, "bucket = \"first\"", "bucket = \"other\"");
    w.service.restart("");
    let now = device_store(&w, &s).coverage(vault).unwrap().targets;
    assert!(now[1].report.is_none() && now[0].report.is_some());
}

/// Every file below a folder, without what the local provider keeps itself.
fn files(root: &std::path::Path) -> BTreeMap<String, Vec<u8>> {
    let mut all = restored(root);
    all.retain(|name, _| !name.contains(".s3s"));
    all
}

#[test]
fn a_provider_that_does_not_answer_gets_no_report() {
    let Some(w) = World::with_targets(
        "[[targets]]\nkind = \"s3\"\nid = \"away\"\nendpoint = \"http://127.0.0.1:9\"\n\
         region = \"r\"\nbucket = \"b\"\nprefix = \"\"\naccess_key = \"a\"\nsecret_key = \"s\"\n\
         replica = true\n",
    ) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (s, _kit, vault) = new_vault(&w);
    let (ok, _) = service_command(&w, &["qualify-target", "away"]);
    assert!(!ok);
    let t = device_store(&w, &s).coverage(vault).unwrap().targets[1].clone();
    assert!(t.report.is_none());
}
