//! More steps of the browser client in a real Firefox, beside those of
//! `web_app`: each test is a script in `web/app/test` with a service of its
//! own, so that they run side by side. Needs what `web_app` needs.

mod common;

use std::path::Path;
use std::process::Command;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use common::*;

/// Runs a script. With `relayed`, the browser reaches the service through a
/// relay in the script, which can hold, slow down and refuse requests.
fn run(script: &str, relayed: bool) {
    run_with(script, relayed, "", |_| {});
}

/// So many browsers run at once: more only make each of them slow, and then
/// the steps wait in vain.
const BROWSERS: usize = 6;

struct Turn;

static RUNNING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

fn turn() -> Turn {
    let free = RUNNING.0.lock().unwrap();
    let mut running = RUNNING.1.wait_while(free, |n| *n >= BROWSERS).unwrap();
    *running += 1;
    Turn
}

impl Drop for Turn {
    fn drop(&mut self) {
        *RUNNING.0.lock().unwrap() -= 1;
        RUNNING.1.notify_one();
    }
}

/// Runs a script on a service with these limits. While it waits for the file
/// `asked` in its folder to go, `help` does what a page cannot do.
fn run_with(script: &str, relayed: bool, limits: &str, mut help: impl FnMut(&mut World)) {
    let app = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/app");
    let dist = app.join("dist");
    if !dist.join("index.html").exists() || !app.join("node_modules/puppeteer-core").exists() {
        skip("web/app is not built");
        return;
    }
    if !Path::new("/usr/bin/firefox").exists() {
        skip("Firefox is missing");
        return;
    }
    let page = if relayed {
        format!("http://127.0.0.1:{}", free_port())
    } else {
        "{url}".into()
    };
    let web = format!(
        "pairing_seconds = 120\n{limits}\n[web]\nroot = \"{}\"\npublic_url = \"{page}\"\nclient_id = \"drive-web\"\nclient_secret = \"web secret\"\n",
        dist.canonicalize().unwrap().display()
    );
    let Some(mut w) = World::configured("", &format!("\n{web}")) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let _turn = turn();
    let mut child = Command::new("node")
        .arg(app.join("test").join(script))
        .arg(page.replace("{url}", &w.service.url))
        .arg(w.dir.path())
        .env("SERVICE", &w.service.url)
        .env("TARGET", &w.target)
        .spawn()
        .unwrap();
    let asked = w.dir.path().join("asked");
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if asked.exists() {
            help(&mut w);
            std::fs::remove_file(&asked).unwrap();
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(status.success(), "{script} failed, see above");
    assert!(
        !contains(&every_stored_byte(&w.target), b"WEB-PLAINTEXT"),
        "the storage holds plaintext"
    );
}

#[test]
fn uploads_are_never_lost_without_a_word() {
    run("transfers.mjs", false);
}

#[test]
fn the_only_key_stays_and_damage_is_told_from_a_lost_connection() {
    run("safety.mjs", true);
}

#[test]
fn a_slow_and_a_silent_connection_end_no_transfer() {
    run("slow.mjs", true);
}

#[test]
fn what_an_earlier_version_kept_still_works() {
    run("earlier.mjs", false);
}

#[test]
fn many_small_files_leave_the_page_free() {
    run("many.mjs", false);
}

#[test]
fn the_file_view_shows_names_places_and_what_files_say() {
    run("browse.mjs", false);
}

#[test]
fn many_items_change_together_and_the_storage_is_freed() {
    run("change.mjs", false);
}

#[test]
fn a_finger_selects_several_items() {
    run("touch.mjs", false);
}

#[test]
fn a_folder_downloads_as_one_checked_archive() {
    run("take.mjs", false);
}

#[test]
fn an_open_vault_outlives_its_session_and_locks_when_left() {
    run("session.mjs", true);
}

#[test]
fn a_kit_is_replaced_and_what_does_not_fit_is_said_before() {
    run_with("kit.mjs", true, "quota_bytes = 8000000\n", |_| {});
}

#[test]
fn a_second_owner_and_a_browser_that_keeps_nothing() {
    run("owners.mjs", true);
}

/// The newest revision is lost, in the database and in the storage, as after
/// a restore from an old backup.
#[test]
fn a_lost_end_of_the_history_is_decided_by_its_owner() {
    run_with("history.mjs", false, "", |w| {
        w.service.stop();
        w._rt.block_on(async {
            let pool = sqlx::PgPool::connect(&w.db).await.unwrap();
            sqlx::query("DELETE FROM reservations")
                .execute(&pool)
                .await
                .unwrap();
            let key: String = sqlx::query_scalar(
                "DELETE FROM revisions WHERE number = (SELECT max(number) FROM revisions) \
                 RETURNING record_key",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            std::fs::remove_file(w.target.join(key)).unwrap();
        });
        w.service.restart("");
        w.service.wait_ready();
    });
}

/// The queue of uploads, the service worker and the words, without a browser.
#[test]
fn the_parts_of_the_web_app_that_need_no_browser() {
    let app = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/app");
    let Ok(out) = Command::new("node")
        .args(["--test", "test/unit/"])
        .current_dir(app)
        .output()
    else {
        skip("Node is missing");
        return;
    };
    println!("{}", String::from_utf8_lossy(&out.stdout));
    assert!(out.status.success(), "the unit tests failed, see above");
}
