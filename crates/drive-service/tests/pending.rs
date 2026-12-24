//! A change that the service accepted while the recovery storage does not take
//! it: no client calls it saved, nothing else is changed meanwhile, and it
//! becomes saved later without a second revision; see `common`.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use drive_client::store::is_pending;
use drive_client::{Session, Store};
use drive_remote::VaultStore;

/// The exporter gets no work until `start_exporter`.
fn stop_exporter(w: &World) {
    w.sql(
        "CREATE FUNCTION hold_exports() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN NEW.lease_until := now() + interval '1 day'; RETURN NEW; END $$",
    );
    w.sql(
        "CREATE TRIGGER hold_exports BEFORE INSERT ON export_jobs \
         FOR EACH ROW EXECUTE FUNCTION hold_exports()",
    );
}

fn start_exporter(w: &World) {
    w.sql("DROP TRIGGER hold_exports ON export_jobs");
    w.sql("DROP FUNCTION hold_exports");
    w.sql("UPDATE export_jobs SET lease_until = NULL");
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(40);
    while !done() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_change_that_is_not_in_the_recovery_storage_is_pending() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (first, _kit, vault) = new_vault(&w);
    let mut remote = device_store(&w, &first);
    remote.patience = Duration::from_secs(1);
    let store = Arc::new(VaultStore { remote, vault });
    let mut s = Session::open(store.clone(), first.state.clone(), clock).unwrap();
    let before = s.head();
    let revisions = || {
        query(&w, "SELECT count(*) FROM revisions")
            .parse::<u64>()
            .unwrap()
    };
    let had = revisions();

    stop_exporter(&w);
    let e = s.mkdir("/one").unwrap_err();
    assert!(is_pending(&e), "{e}");
    assert!(store.unsettled());
    assert_eq!(s.head(), before, "nothing is shown as saved");
    let e = s.mkdir("/two").unwrap_err();
    assert!(is_pending(&e), "{e}");
    assert!(e.message.contains("this one was not made"), "{e}");
    assert_eq!(revisions(), had + 1);

    start_exporter(&w);
    until("the change is saved", || store.remote.settled().is_ok());
    s.reload().unwrap();
    assert!(s.catalog.lookup("/one").is_some());
    s.mkdir("/two").unwrap();
    assert_eq!(revisions(), had + 2);
}

#[test]
fn a_vault_that_is_still_being_saved_keeps_its_keys() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    stop_exporter(&w);
    let mut remote = w.store("owner");
    remote.patience = Duration::from_secs(1);
    let made = drive_client::create_vault(&remote, "first", clock).unwrap();
    assert!(made.pending);
    start_exporter(&w);
    until("the vault is saved", || remote.settled().is_ok());
    let store = VaultStore {
        vault: made.state.vault(),
        remote,
    };
    Session::open(Arc::new(store), made.state, clock).unwrap();
}

#[test]
fn an_upload_of_the_daemon_waits_until_it_is_saved() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let desk = Desk::with(&w, &[("DRIVE_DAEMON_FAULT", "patience=1")]);
    let revisions = || {
        query(&w, "SELECT count(*) FROM revisions")
            .parse::<u64>()
            .unwrap()
    };
    let had = revisions();
    stop_exporter(&w);
    let job = desk.ok(&["upload", &desk.file("a.txt", b"a"), "/"])["job"]
        .as_i64()
        .unwrap();
    until("the change arrives", || revisions() == had + 1);
    // Several attempts later it is still not called complete.
    std::thread::sleep(Duration::from_secs(6));
    // Between two attempts it says why. A busy computer may be inside one.
    until("it says what it waits for", || {
        let j = desk.job(job);
        assert_ne!(j["state"], "complete", "{j}");
        j.to_string().contains("Saving recovery record")
    });
    start_exporter(&w);
    desk.wait(job, "complete");
    assert_eq!(revisions(), had + 1, "one revision");
}
