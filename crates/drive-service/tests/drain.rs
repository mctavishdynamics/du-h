//! A storage that is only read, that goes, and that is gone: it gives up
//! nothing before the others have it and were read back. Needs
//! DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;
use drive_archive::kit::Kit;
use drive_archive::{layout, Id};
use drive_client::Session;
use drive_protocol as wire;

fn local(id: &str, dir: &Path) -> String {
    format!(
        "[[targets]]\nkind = \"server-local\"\nid = \"{id}\"\nroot = \"{}\"\nreplica = true\n\n",
        dir.display()
    )
}

/// Gives a target another state, and starts the service with it.
fn state(w: &mut World, id: &str, state: &str) {
    w.service.stop();
    let text = fs::read_to_string(&w.service.config).unwrap();
    let line = format!("id = \"{id}\"\n");
    let (before, after) = text.split_once(&line).unwrap();
    let after = match after.strip_prefix("state = ") {
        Some(rest) => rest.split_once('\n').unwrap().1,
        None => after,
    };
    let text = format!("{before}{line}state = \"{state}\"\n{after}");
    fs::write(&w.service.config, text).unwrap();
}

fn of(w: &World, s: &Session, id: &str) -> wire::TargetCoverage {
    let c = device_store(w, s).coverage(s.state.vault()).unwrap();
    c.targets.into_iter().find(|t| t.target_id == id).unwrap()
}

fn objects(root: &Path, vault: Id) -> Vec<PathBuf> {
    let dir = root.join(layout::OBJECTS_PREFIX).join(vault.hex());
    let mut out: Vec<PathBuf> = fs::read_dir(dir)
        .map(|r| r.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    out.sort();
    out
}

fn restore(w: &World, kit: &Kit, roots: &[&Path]) -> Result<PathBuf, String> {
    let kit_path = w.dir.path().join(format!("{}.kit", Id::random().hex()));
    fs::write(&kit_path, kit.render(None, None)).unwrap();
    let out = w.dir.path().join(format!("restore-{}", Id::random().hex()));
    let mut cmd = Command::new(reader());
    cmd.arg("restore").arg("--key-file").arg(&kit_path);
    for r in roots {
        cmd.arg("--source").arg(r);
    }
    let r = cmd.arg("--output").arg(&out).output().unwrap();
    match r.status.success() {
        true => Ok(out),
        false => Err(String::from_utf8_lossy(&[r.stdout, r.stderr].concat()).into_owned()),
    }
}

#[test]
fn a_storage_goes_only_after_the_others_have_everything() {
    let dir = tempfile::tempdir().unwrap();
    let (second, third) = (dir.path().join("second"), dir.path().join("third"));
    let more = [local("second", &second), local("third", &third)].concat();
    let spread = "[placement]\nspread = true\ncopies = 2\n";
    let Some(mut w) = World::with_targets(&(more + spread)) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, kit, vault) = new_vault(&w);
    let data = sample(400_000, "drained");
    add_file(&mut s, "a.bin", &data);
    until("both copies", || {
        objects(&second, vault).len() == objects(&w.target, vault).len()
    });
    assert!(objects(&third, vault).is_empty());

    // The third cannot be written. The second does not go, whatever the
    // operator says, and a stop in between changes nothing.
    let held = objects(&second, vault).len() as u64;
    let folder = third.join(layout::OBJECTS_PREFIX);
    fs::create_dir_all(&folder).unwrap();
    let writable = |yes: bool| {
        use std::os::unix::fs::PermissionsExt;
        let mode = if yes { 0o755 } else { 0o555 };
        fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
    };
    writable(false);
    state(&mut w, "second", "retired");
    w.service.restart("");
    let waits = |w: &World, s: &Session| {
        until_ok("the drain says what it waits for", || {
            let d = of(w, s, "second").drain.unwrap();
            match d.left_objects == Some(held) {
                true => Ok(d),
                false => Err(format!("{d:?}")),
            }
        })
    };
    s.reload().unwrap();
    let d = waits(&w, &s);
    assert!(!d.done && d.why.unwrap().contains("too few copies"));
    assert_eq!(of(&w, &s, "second").state, "retired");
    w.service.stop();
    w.service.restart("after-placed-copy");
    s.reload().unwrap();
    waits(&w, &s);
    writable(true);
    // It stops once while the copies are made.
    assert_ne!(w.service.expect_exit(), 0);
    w.service.restart("");
    s.reload().unwrap();
    until("the second is no longer needed", || {
        of(&w, &s, "second").drain.unwrap().done
    });
    assert_eq!(objects(&third, vault).len() as u64, held);
    let out = restore(&w, &kit, &[&third]).unwrap();
    assert_eq!(fs::read(out.join("a.bin")).unwrap(), data);

    // From the next start on it is not asked for anything, even gone.
    w.service.stop();
    fs::rename(&second, dir.path().join("sold")).unwrap();
    w.service.restart("");
    s.reload().unwrap();
    let c = device_store(&w, &s).coverage(vault).unwrap();
    assert_eq!(c.targets.len(), 2, "{c:?}");
    add_file(&mut s, "b.bin", &data);
    until("new files have both copies", || {
        objects(&third, vault).len() == objects(&w.target, vault).len()
    });
    let rows = "SELECT count(*)::text FROM replicas WHERE target_id = 'second'";
    assert_eq!(query(&w, rows), "0");
}

/// A stop between a copy and its note: the service does not know of the copy.
/// The file has one copy that counts, so the storage may not go yet.
#[test]
fn a_storage_does_not_go_while_a_file_waits_for_its_copy() {
    let dir = tempfile::tempdir().unwrap();
    let (second, third) = (dir.path().join("second"), dir.path().join("third"));
    let more = [local("second", &second), local("third", &third)].concat();
    let spread = "[placement]\nspread = true\ncopies = 2\n";
    let Some(mut w) = World::with_targets(&(more + spread)) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _, vault) = new_vault(&w);
    add_file(&mut s, "a.bin", &sample(400_000, "not noted"));
    let notes = format!(
        "FROM replicas WHERE target_id = 'second' AND key LIKE '{}%'",
        layout::OBJECTS_PREFIX
    );
    let noted = format!("SELECT count(*)::text {notes}");
    until("both copies and their notes", || {
        let all = objects(&w.target, vault).len();
        all > 0 && query(&w, &noted) == all.to_string()
    });
    let held = objects(&second, vault).len() as u64;
    let folder = third.join(layout::OBJECTS_PREFIX);
    fs::create_dir_all(&folder).unwrap();
    let writable = |mode| {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
    };
    writable(0o555);
    w.service.stop();
    w.sql(&format!("DELETE {notes}"));
    state(&mut w, "second", "retired");
    w.service.restart("");
    s.reload().unwrap();
    let d = until_ok("the look at the drain", || {
        let d = of(&w, &s, "second").drain.unwrap();
        match d.left_objects {
            Some(_) => Ok(d),
            None => Err("no look yet"),
        }
    });
    assert!(!d.done && d.left_objects == Some(held), "{d:?}");
    // More looks change nothing while the third takes no copy.
    w.service.rounds("replicate", 2);
    let d = of(&w, &s, "second").drain.unwrap();
    assert!(!d.done && d.why.unwrap().contains("too few copies"));
    writable(0o755);
    until("the second is no longer needed", || {
        of(&w, &s, "second").drain.unwrap().done
    });
    assert_eq!(objects(&third, vault).len() as u64, held);
}

#[test]
fn fewer_copies_than_before_need_a_word_of_the_operator() {
    let dir = tempfile::tempdir().unwrap();
    let second = dir.path().join("second");
    let Some(mut w) = World::with_targets(&local("second", &second)) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, kit, vault) = new_vault(&w);
    let data = sample(300_000, "two copies");
    add_file(&mut s, "a.bin", &data);
    until("the copy", || of(&w, &s, "second").lag == 0);

    // Only read: it keeps what it has and gets nothing new.
    state(&mut w, "second", "read-only");
    w.service.restart("");
    s.reload().unwrap();
    let before = objects(&second, vault);
    add_file(&mut s, "b.bin", &data);
    w.service.rounds("replicate", 2);
    assert_eq!(objects(&second, vault), before);
    let t = of(&w, &s, "second");
    assert!(
        t.partial && t.state == "read-only" && t.pending_objects == 0,
        "{t:?}"
    );

    state(&mut w, "second", "draining");
    w.service.restart("");
    s.reload().unwrap();
    let why = until_ok("the reason", || {
        let d = of(&w, &s, "second").drain.unwrap();
        d.why
            .filter(|w| w.contains("copies = 1"))
            .ok_or("no reason")
    });
    assert!(why.contains("should have 2 copies"), "{why}");

    // The operator accepts one copy. The one that stays has lost an object:
    // it comes back from the storage that goes, before that may go.
    w.service.stop();
    let lost = objects(&w.target, vault)
        .into_iter()
        .find(|p| before.iter().any(|b| b.file_name() == p.file_name()))
        .unwrap();
    fs::remove_file(&lost).unwrap();
    change_config(&w, "[limits]\n", "[placement]\ncopies = 1\n\n[limits]\n");
    w.service.restart("");
    s.reload().unwrap();
    until("the second may go", || {
        of(&w, &s, "second").drain.unwrap().done
    });
    assert!(lost.exists());
    let first = w.target.clone();
    let out = restore(&w, &kit, &[&first]).unwrap();
    assert_eq!(fs::read(out.join("a.bin")).unwrap(), data);

    // It is wanted again: it is a storage like the others.
    state(&mut w, "second", "active");
    w.service.restart("");
    s.reload().unwrap();
    until("it catches up", || {
        let t = of(&w, &s, "second");
        t.lag == 0 && !t.partial && t.drain.is_none()
    });
    let out = restore(&w, &kit, &[&second]).unwrap();
    assert_eq!(fs::read(out.join("b.bin")).unwrap(), data);
}

#[test]
fn the_main_storage_cannot_be_drained() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    state(&mut w, "local-1", "draining");
    let (ok, said) = service_command(&w, &["check-target", "local-1"]);
    assert!(!ok && said.contains("write another target first"), "{said}");
}
