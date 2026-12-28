//! More steps of the browser client in a real Firefox, beside those of
//! `web_app`: each test is a script in `web/app/test` with a service of its
//! own, so that they run side by side. Needs what `web_app` needs.

mod common;

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use common::*;
use drive_archive::model::{caps, Bootstrap, OpKind, Operation, Revision};
use drive_archive::Id;
use drive_client::pairing::{complete_pairing, fingerprint, PairingKeys};
use drive_client::Session;
use drive_protocol as wire;
use drive_remote::{RemoteStore, VaultStore};

/// Runs a script. With `relayed`, the browser reaches the service through a
/// relay in the script, which can hold, slow down and refuse requests.
fn run(script: &str, relayed: bool) {
    run_with(script, relayed, "", |_, _| {});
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

/// What a script finds in its environment beside its service.
static MORE: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// Runs a script on a service with these limits. While it waits for the file
/// `asked` in its folder to go, `help` does what a page cannot do; the file
/// says what.
fn run_with(script: &str, relayed: bool, limits: &str, mut help: impl FnMut(&mut World, &str)) {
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
        .env("PROVIDER", &w.idp.issuer)
        .env("TARGET", &w.target)
        .env("SERVICE_COMMIT", drive_service::COMMIT)
        .envs(MORE.lock().unwrap().iter().cloned())
        .spawn()
        .unwrap();
    let asked = w.dir.path().join("asked");
    // Each step of a script has its own end; this is one for all of them.
    let status = until_within(Duration::from_secs(1200), script, || {
        if let Some(status) = child.try_wait().unwrap() {
            return Ok(status);
        }
        if let Ok(what) = std::fs::read_to_string(&asked) {
            help(&mut w, &what);
            std::fs::remove_file(&asked).unwrap();
        }
        Err("it still runs")
    });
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
fn folders_are_columns_and_steps_are_taken_back() {
    run("columns.mjs", false);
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
fn two_people_share_a_folder_in_their_browsers() {
    run("shared.mjs", false);
}

#[test]
fn a_kit_is_replaced_and_what_does_not_fit_is_said_before() {
    run_with("kit.mjs", true, "quota_bytes = 8000000\n", |_, _| {});
}

#[test]
fn a_second_owner_and_a_browser_that_keeps_nothing() {
    run("owners.mjs", true);
}

/// The newest revision is lost, in the database and in the storage, as after
/// a restore from an old backup.
fn lose_the_end(w: &mut World) {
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
}

#[test]
fn a_lost_end_of_the_history_is_decided_by_its_owner() {
    run_with("history.mjs", false, "", |w, _| lose_the_end(w));
}

#[test]
fn an_owner_decides_about_an_end_that_only_another_device_saw() {
    run_with("warns.mjs", false, "", |w, _| lose_the_end(w));
}

/// A computer that joins the vault of the browser, with a program of its own.
#[derive(Default)]
struct Guest {
    asked: Option<(PairingKeys, Id, [u8; 32])>,
    session: Option<Session>,
}

impl Guest {
    fn remote(w: &World, keys: &PairingKeys) -> RemoteStore {
        w.store("owner")
            .with_device(keys.device_id, &keys.signing.seed())
    }

    /// Asks to join, and leaves the code that it shows in the file `code`.
    fn ask(&mut self, w: &World) {
        let keys = PairingKeys::generate();
        let created = Self::remote(w, &keys)
            .create_pairing(&wire::CreatePairing {
                vault_id: None,
                device_id: keys.device_id.hex(),
                signing_key: hex::encode(keys.signing.public()),
                unwrap_recipient: keys.unwrap_recipient(),
                platform: "linux".into(),
                capabilities: caps::READ | caps::CONTRIBUTE,
                code_version: drive_client::pairing::CODE_VERSION,
            })
            .unwrap();
        let (bootstrap, _) = Bootstrap::open(&created.bootstrap).unwrap();
        let request = Id::parse_hex(&created.request_id).unwrap();
        let code = fingerprint(
            &bootstrap.trust_anchor,
            request,
            keys.device_id,
            &keys.signing.public(),
            &keys.unwrap_recipient(),
        );
        std::fs::write(w.dir.path().join("code"), code).unwrap();
        self.asked = Some((keys, request, bootstrap.trust_anchor));
    }

    /// Opens the vault once the owner approved the request.
    fn join(&mut self, w: &World) {
        let (keys, request, anchor) = self.asked.take().unwrap();
        let info = Self::remote(w, &keys).get_pairing(request).unwrap();
        let vault = Id::parse_hex(&query(w, "SELECT encode(vault_id, 'hex') FROM vaults")).unwrap();
        let store = || {
            Arc::new(VaultStore {
                remote: Self::remote(w, &keys),
                vault,
            })
        };
        let state = complete_pairing(
            store(),
            &keys,
            anchor,
            vault,
            Id::parse_hex(info.grant_id.as_deref().unwrap()).unwrap(),
            &wire::b64::decode(info.envelope.as_deref().unwrap()).unwrap(),
            "guest",
            clock,
        )
        .unwrap();
        self.session = Some(Session::open(store(), state, clock).unwrap());
    }

    fn session(&mut self) -> &mut Session {
        self.session.as_mut().unwrap()
    }

    /// Adds small files with numbers from `first` on, 100 in a revision.
    fn add(&mut self, first: usize, count: usize) {
        let s = self.session();
        s.reload().unwrap();
        let all: Vec<usize> = (first..first + count).collect();
        for some in all.chunks(100) {
            let mut staged = Vec::new();
            let mut ops = Vec::new();
            for i in some {
                let name = format!("file {i:05}.txt");
                let v = s
                    .stage_bytes(name.as_bytes(), 1_700_000_000_000_000_000, &name)
                    .unwrap();
                let mut op = Operation::new(OpKind::CreateFile, Id::random());
                op.parent_id = Some(s.state.root());
                op.name = Some(name.into_bytes());
                op.version_id = Some(v.version_id);
                op.manifest_digest = Some(v.manifest_digest);
                ops.push(op);
                staged.push(v);
            }
            s.commit(ops, &staged).unwrap();
        }
    }

    /// Signs a revision that no reader can apply: it deletes a folder for
    /// good, which only an owner device may.
    fn write_nonsense(&mut self) {
        let s = self.session();
        s.reload().unwrap();
        let kept = s.catalog.lookup("/Kept").unwrap();
        let (number, digest) = s.head();
        let vault = s.state.vault();
        let r = s.store.reserve(vault, number, digest, &[]).unwrap();
        let (key, device) = (&s.keys.device, s.state.device());
        let ops = vec![Operation::new(OpKind::Purge, kept)];
        let made = s.sign_revision(number, digest, ops, &[], None, key, device);
        let mut revision = Revision::open(&made).unwrap().revision;
        revision.reservation_id = r.reservation_id;
        revision.operation_ids = vec![r.operation_id];
        s.store.publish(vault, &r, &revision.seal(key)).unwrap();
    }
}

#[test]
fn an_owner_goes_on_from_before_a_change_that_is_not_valid() {
    let mut guest = Guest::default();
    run_with("repair.mjs", false, "", |w, what| match what {
        "ask" => guest.ask(w),
        "join" => guest.join(w),
        _ => guest.write_nonsense(),
    });
}

#[test]
fn a_limit_for_earlier_versions_deletes_only_what_was_shown() {
    run("limit.mjs", false);
}

#[test]
fn a_vault_without_a_deployment_asks_the_owner_for_it() {
    let mut desk = None;
    run_with("deployment.mjs", false, "", |w, what| {
        if what == "make" {
            desk = Some(Desk::new(w));
            return;
        }
        let d = desk.as_ref().unwrap();
        if let Some((how, code)) = what.split_once(' ') {
            let list = d.ok(&["pairings"]);
            let request = list["pairings"][0]["request"].as_str().unwrap().to_string();
            let given = match how {
                "own" => "read,contribute,derive,owner",
                _ => "read,contribute",
            };
            let args = ["approve", &request, "--code", code, "--label", "browser"];
            d.ok(&[&args[..], &["--capabilities", given]].concat());
            return;
        }
        // The other device reads what the browser chose.
        until("the choice", || {
            let p = d.ok(&["profile"]);
            p["profile"] == "localEncryptedStore" && p["agreed"] == true
        });
    });
}

/// Copies every file of `from` that `to` does not have.
fn add_files(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let there = to.join(e.file_name());
        if e.path().is_dir() {
            add_files(&e.path(), &there);
        } else if !there.exists() {
            std::fs::copy(e.path(), there).unwrap();
        }
    }
}

/// Two services go on from one backup, each for one device, and their
/// storages come together again.
#[test]
fn an_owner_keeps_one_end_of_a_history_that_splits() {
    let mut guest = Guest::default();
    run_with("fork.mjs", false, "", |w, what| match what {
        "ask" => guest.ask(w),
        "join" => guest.join(w),
        "backup" => {
            guest.session().reload().unwrap();
            w.service.stop();
            w.back_up_database();
            add_files(&w.target, &w.dir.path().join("base"));
            w.service.restart("");
        }
        _ => {
            w.service.stop();
            w.restore_database();
            w.back_up_database();
            let first = w.dir.path().join("first");
            std::fs::rename(&w.target, &first).unwrap();
            add_files(&w.dir.path().join("base"), &w.target);
            w.service.restart("");
            guest.session().mkdir("/Made there").unwrap();
            w.service.stop();
            w.restore_database();
            add_files(&first, &w.target);
            w.service.restart("");
        }
    });
}

/// What a device verified stays with it, so that the next unlock asks only
/// for what is new.
#[test]
fn a_second_unlock_asks_only_for_what_is_new() {
    let mut guest = Guest::default();
    run_with("kept.mjs", true, "", |w, what| match what {
        "ask" => guest.ask(w),
        "join" => guest.join(w),
        _ => {
            let (first, count) = what.split_once(' ').unwrap();
            guest.add(first.parse().unwrap(), count.parse().unwrap());
        }
    });
}

#[test]
fn what_two_devices_do_is_said_on_both() {
    run("joined.mjs", true);
}

#[test]
fn a_history_that_is_kept_back_is_a_security_warning() {
    run("unread.mjs", true);
}

#[test]
fn no_row_moves_under_the_pointer_when_uploads_end() {
    run("still.mjs", true);
}

#[test]
fn a_video_in_a_strange_container_plays_without_a_copy() {
    run("repack.mjs", false);
}

/// The page asks for a converter that starts, or for one that holds nothing.
#[test]
fn a_person_lets_the_server_convert_one_video() {
    if !Path::new("/usr/bin/bwrap").exists() || !Path::new("/usr/bin/ffmpeg").exists() {
        return skip("bubblewrap or FFmpeg is missing");
    }
    let port = free_port();
    let table = format!("\n[converter]\nurl = \"http://127.0.0.1:{port}\"\n");
    let scratch = tempfile::tempdir().unwrap();
    let mut now = None;
    run_with("lent.mjs", false, &table, |w, what| match what {
        "start" => {
            now = None;
            for e in std::fs::read_dir(scratch.path()).unwrap().flatten() {
                std::fs::remove_dir_all(e.path()).unwrap();
            }
            let c = Converter::start(&w.service.url, port, scratch.path(), "600000");
            now = Some(c);
        }
        // Each video that it holds has a folder for its decoder.
        "idle" => {
            assert!(now.is_some());
            until_within(Duration::from_secs(10), "an empty converter", || {
                let left = std::fs::read_dir(scratch.path()).unwrap().count();
                if left == 0 {
                    Ok(())
                } else {
                    Err(format!("{left} videos"))
                }
            });
        }
        other => panic!("{other}"),
    });
}

/// The website is the test's own, and the server gets its fetcher when the
/// script asks for it.
#[test]
fn a_person_lets_the_server_download_a_link() {
    let site = common::site::Site::start();
    let page = |data: Vec<u8>, slow: u64| common::site::Page {
        data: Arc::new(data),
        parts: true,
        slow: Duration::from_millis(slow),
        ..Default::default()
    };
    let packed = drive_fetch::unzip::make::zip(&[
        drive_fetch::unzip::make::file("Harbour/plan.txt", b"WEB-PLAINTEXT the plan"),
        drive_fetch::unzip::make::file("Harbour/photos/quay.txt", b"WEB-PLAINTEXT the quay"),
        drive_fetch::unzip::make::file("../../outside.txt", b"a trap"),
    ]);
    site.put("/get/harbour.zip", page(packed, 0));
    // About ten seconds.
    site.put("/get/slow.bin", page(sample(20 << 20, "WEB-PLAINTEXT"), 30));
    MORE.lock().unwrap().push(("SITE".into(), site.url.clone()));
    let port = free_port();
    let mut now = None;
    run_with(
        "link.mjs",
        false,
        &Fetcher::table(port),
        |w, what| match what {
            "start" => now = Some(Fetcher::start(&w.service.url, port, true)),
            other => panic!("{other}"),
        },
    );
    drop(now);
}

/// The recovery storage takes nothing until it is let go.
#[test]
fn what_is_not_stored_yet_is_not_called_saved() {
    run_with("pending.mjs", false, "", |w, what| match what {
        "hold" => {
            w.sql(
                "CREATE FUNCTION hold_exports() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN NEW.lease_until := now() + interval '1 day'; RETURN NEW; END $$",
            );
            w.sql(
                "CREATE TRIGGER hold_exports BEFORE INSERT ON export_jobs \
                 FOR EACH ROW EXECUTE FUNCTION hold_exports()",
            );
        }
        _ => {
            w.sql("DROP TRIGGER hold_exports ON export_jobs");
            w.sql("DROP FUNCTION hold_exports");
            w.sql("UPDATE export_jobs SET lease_until = NULL");
        }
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

/// The console and a customer with a storage of their own, side by side.
#[test]
fn a_service_with_several_accounts_in_the_browser() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        skip("DRIVE_TEST_S3FS is not set");
        return;
    };
    s3.bucket("theirs");
    MORE.lock().unwrap().extend([
        ("S3".into(), s3.endpoint.clone()),
        ("S3_ACCESS".into(), S3_ACCESS.into()),
        ("S3_SECRET".into(), S3_SECRET.into()),
    ]);
    // The role comes from a command here, so that it can end meanwhile.
    let hosted = HOSTED.replace("administrators = [\"boss\"]\n", "");
    run_with("hosted.mjs", false, &hosted, |w, what| {
        let args: &[&str] = match what {
            "give" => &["add-administrator", "boss"],
            _ => &["remove-administrator", "boss", "--also-the-last"],
        };
        let (ok, said) = service_command(w, args);
        assert!(ok, "{said}");
    });
}
