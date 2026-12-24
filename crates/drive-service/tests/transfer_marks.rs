//! What the evidence strip of a transfer rests on (InteractionModel): an
//! upload whose record is being saved claims nothing yet, a finished one
//! shows the marks of its file, and one whose version was deleted for good
//! shows none. Needs DRIVE_TEST_DATABASE_URL.

mod common;

use common::*;
use serde_json::{json, Value};

#[test]
fn the_row_of_an_upload_speaks_only_for_what_the_vault_holds() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let hold = w.dir.path().join("hold");
    let fault = format!("hold-after-manifest={}", hold.display());
    let d = Desk::with(&w, &[("DRIVE_DAEMON_FAULT", &fault)]);
    let job = d.ok(&["upload", &d.file("a.txt", b"marks"), "/"])["job"].clone();
    until("the record", || hold.exists());
    let shown = || {
        let r = d.call(json!({"op": "jobs"})).unwrap();
        let all = r["jobs"].as_array().unwrap().clone();
        all.into_iter().find(|j| j["job"] == job).unwrap()
    };
    let holds = |version: &Value| {
        let ask =
            json!({"op": "view", "view": "holds", "params": {"versions": [version, "nonsense"]}});
        d.call(ask).unwrap()["holds"].as_array().unwrap().clone()
    };
    let j = shown();
    assert_eq!(
        (&j["state"], &j["publishing"]),
        (&json!("publishing"), &json!(true)),
        "{j}"
    );
    assert!(holds(&j["version"]).is_empty(), "the vault has it already");
    std::fs::remove_file(&hold).unwrap();
    d.wait(job.as_i64().unwrap(), "complete");

    let j = shown();
    assert_eq!(j["publishing"], false);
    let one = holds(&j["version"]);
    assert_eq!(one.len(), 1);
    assert_eq!(
        (&one[0]["name"], &one[0]["revision"]),
        (&json!("a.txt"), &j["revision"])
    );
    assert!(one[0]["checked"].is_null(), "nobody read it back");
    // A download reads every byte back, and the marks say so.
    let to = w.dir.path().join("out");
    std::fs::create_dir(&to).unwrap();
    let down = d.ok(&["download", "/a.txt", to.to_str().unwrap()])["job"].clone();
    d.wait(down.as_i64().unwrap(), "complete");
    assert_eq!(holds(&j["version"])[0]["checked"]["ok"], true);
    // A later version changes nothing about this one; a purge does.
    d.ok(&["purge", "/a.txt", "--live", "--yes"]);
    assert_eq!(shown()["state"], "complete");
    assert!(
        holds(&j["version"]).is_empty(),
        "a deleted version keeps its marks"
    );
}
