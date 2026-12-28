//! The desktop window on a virtual display, driven with the keyboard and
//! the mouse, against a daemon and the service. What the window did is
//! checked through the daemon's own command line. DRIVE_TEST_DESKTOP names
//! the built window (see desktop/), DRIVE_TEST_XDOTOOL the xdotool program;
//! also needs DRIVE_TEST_DATABASE_URL, Xvfb and FFmpeg. SHOTS=<folder>
//! saves pictures of the surfaces.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use common::desk::drop_files;
use common::screen::{until, Screen};
use common::*;

#[test]
fn the_window_unlocks_browses_and_changes_the_vault() {
    let (Ok(bin), Ok(tool)) = (
        std::env::var("DRIVE_TEST_DESKTOP"),
        std::env::var("DRIVE_TEST_XDOTOOL"),
    ) else {
        skip("DRIVE_TEST_DESKTOP or DRIVE_TEST_XDOTOOL is not set");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        skip("DRIVE_TEST_S3FS is not set");
        return;
    };
    let (convert, fetch) = (free_port(), free_port());
    let mirror = s3.target("s3-mirror", "mirror", "root", true);
    let Some(w) = World::configured(
        &mirror,
        &format!(
            "pairing_seconds = 600\n\n[converter]\nurl = \"http://127.0.0.1:{convert}\"\n{}",
            Fetcher::table(fetch)
        ),
    ) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let drive = workspace_bin("drive-daemon", "drive");
    let home = w.dir.path().join("device");
    let s = |p: &Path| p.display().to_string();
    let (token, pass) = (w.dir.path().join("token"), w.dir.path().join("pass"));
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "window passphrase\n").unwrap();
    let hold = w.dir.path().join("hold");
    let fault = format!("hold-after-walk={}", hold.display());
    // Without copies of its own the film goes to the converter of the server.
    let alone = [("DRIVE_TEST_NO_COPIES", "1")];
    let d = DaemonProc::spawn_with(&drive, &home, &fault, &[], &alone);
    let ok = |args: &[&str]| {
        let (code, r) = d.cli(args);
        assert_eq!(code, 0, "{args:?}: {r}");
        r
    };
    ok(&[
        "create-vault",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&token),
        "--passphrase-file",
        &s(&pass),
        "--kit-out",
        &s(&w.dir.path().join("kit")),
        "--label",
        "test computer",
    ]);
    // The kit proves itself before recovery counts as ready.
    let r = ok(&["test-kit", &s(&w.dir.path().join("kit"))]);
    assert_eq!(r["recovery"], "recovery-ready");
    assert_eq!(r["recoveryRead"], "service", "{r}");
    ok(&["mkdir", "/Holiday"]);
    let files = w.dir.path().join("files");
    fs::create_dir_all(&files).unwrap();
    fs::write(files.join("notes.txt"), b"some notes\n").unwrap();
    let photo = files.join("photo.png");
    let st = Command::new("/usr/bin/ffmpeg")
        .args([
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=900x600:rate=1",
            "-frames:v",
            "1",
        ])
        .arg(&photo)
        .status()
        .unwrap();
    assert!(st.success());
    ok(&["upload", &s(&files.join("notes.txt")), "/", "--wait"]);
    ok(&["upload", &s(&photo), "/", "--wait"]);
    ok(&["access", "add", "copy", "--source", &s(&w.target)]);
    ok(&["access", "check", "copy"]);
    // With a read path of its own the test needs no service.
    let r = ok(&["test-kit", &s(&w.dir.path().join("kit"))]);
    assert_eq!(r["recoveryRead"], "independent", "{r}");
    ok(&["lock"]);

    let names = |path: &str| -> Vec<String> {
        let (_, r) = d.cli(&["ls", path]);
        r["entries"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|e| e["name"].as_str().unwrap().to_string())
                    .collect()
            })
            .unwrap_or_default()
    };
    let locked = || d.cli(&["status"]).1["locked"] == true;

    // The player of the window looks for the command on the path.
    let mut path = vec![Path::new(env!("CARGO_BIN_EXE_drive-service")).with_file_name("")];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(path).unwrap();
    let v = Screen::open_with(&bin, &tool, &home, &[("PATH", path.to_str().unwrap())]);
    v.picture("01-locked");
    // A wrong passphrase stays locked; the field has the focus at once.
    v.write("wrong one");
    v.keys(&["Return"]);
    v.wait_for("error");
    assert!(locked());
    v.picture("02-refused");
    v.keys(&["ctrl+a"]);
    v.write("window passphrase");
    v.keys(&["Return"]);
    until("the unlock", || !locked());
    v.wait_for("photo.png");
    v.picture("03-files");

    // The list has the focus: folder, notes.txt, photo.png.
    v.keys(&["Down", "Down", "Down"]);
    v.wait_for("side-open");
    v.picture("04-panel");
    // Space shows the file over the whole window, and closes that again.
    v.keys(&["space"]);
    v.wait_for("viewer-close");
    v.picture("04-whole");
    v.keys(&["space"]);
    v.wait_gone("viewer-close");
    v.keys(&["Up", "F2"]);
    v.picture("05-rename");
    // The name without its extension is selected.
    v.write("diary");
    v.keys(&["Return"]);
    until("the rename", || {
        names("/").contains(&"diary.txt".to_string())
    });
    v.wait_for("diary.txt");
    v.keys(&["Home", "Down", "Delete"]);
    until("the trash", || {
        !names("/").contains(&"diary.txt".to_string())
    });

    // Undo brings it back; then the menu of the right button trashes it.
    v.picture("05-undo");
    v.press("undo");
    until("the undo", || names("/").contains(&"diary.txt".to_string()));
    v.wait_for("diary.txt");
    v.right_press("row-1");
    v.picture("05-menu");
    v.keys(&["End", "Return"]);
    until("the trash again", || {
        !names("/").contains(&"diary.txt".to_string())
    });
    // A dialog that is open has the keyboard: Delete changes nothing behind
    // it, and Tab does not lead there.
    v.right_press("row-1");
    v.press("Version history");
    v.wait_for("version-get-0");
    v.picture("05-versions");
    v.keys(&["Delete"]);
    v.keys(&["Tab"; 20]);
    v.keys(&["Delete", "Escape"]);
    v.wait_gone("version-get-0");
    d.rounds("turn", 2);
    assert_eq!(names("/"), ["Holiday", "photo.png"]);

    // A video plays in the window: it goes on, stops, and jumps.
    let film = files.join("film.mp4");
    let made = Command::new("/usr/bin/ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .arg(
            "color=gray:size=640x360:rate=30:duration=140[a];\
             color=red:size=640x360:rate=30:duration=160[b];[a][b]concat",
        )
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=300"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt"])
        .args(["yuv420p", "-crf", "35", "-c:a", "aac"])
        .arg(&film)
        .status()
        .unwrap();
    assert!(made.success());
    ok(&["upload", &s(&film), "/", "--wait"]);
    // The row can still move to its place while the upload ends.
    until("the video in the panel", || {
        v.press("film.mp4");
        v.find("panel-name").is_some_and(|c| c.label == "film.mp4") && v.find("play").is_some()
    });
    // Everything is there before it plays.
    v.wait_for("quality-720");
    v.wait_for("video-place");
    v.picture("05-video-before");
    v.press("play");
    v.wait_for("Pause");
    v.wait_for("video");
    until("the video", || {
        v.find("video-at").is_some_and(|c| c.label != "0:00")
    });
    v.picture("05-video");
    v.press("play");
    until("the pause", || {
        v.find("play").is_some_and(|c| c.label == "Play")
    });
    v.picture("05-video-paused");
    let film = v.wait_for("video");
    let (x, y) = (film.x as u32 - 40, film.y as u32 - 40);
    assert!(!v.has_color(x, y, 80, 80));
    v.press("video-place");
    until("the middle", || {
        v.find("video-at")
            .is_some_and(|c| c.label.starts_with("2:"))
    });
    until("the picture of the middle", || v.has_color(x, y, 80, 80));
    v.picture("05-video-middle");
    // Over the whole window the keys work, and closing it stops nothing.
    v.press("video-full");
    v.wait_for("Leave full screen");
    v.keys(&["space"]);
    v.wait_for("Pause");
    v.picture("05-video-whole");
    v.keys(&["m"]);
    v.wait_for("Sound on");
    v.keys(&["Escape"]);
    v.wait_for("row-1");
    v.wait_for("Pause");
    let at = v.wait_for("video-at").label;
    assert!(at.starts_with("2:") || at.starts_with("3:"), "{at}");
    // The server converts it, from the same place, after the question.
    let scratch = w.dir.path().join("scratch");
    fs::create_dir(&scratch).unwrap();
    let held = || fs::read_dir(&scratch).unwrap().count();
    assert!(!v.wait_for("quality-360").on);
    let _converter = Converter::start(&w.service.url, convert, &scratch, "600000");
    v.press("photo.png");
    v.wait_gone("video-place");
    until("the video again", || {
        v.press("film.mp4");
        v.find("panel-name").is_some_and(|c| c.label == "film.mp4") && v.find("play").is_some()
    });
    v.press("play");
    until("the video goes on", || {
        v.find("video-at").is_some_and(|c| c.label != "0:00")
    });
    v.press("video-place");
    until("the middle again", || v.has_color(x, y, 80, 80));
    v.wait_for("quality-360");
    v.picture("05-video-quality");
    v.press("quality-360");
    v.wait_for("modal-ok");
    v.picture("05-video-question");
    assert_eq!(held(), 0);
    v.press("modal-ok");
    until("the words", || {
        v.find("quality-words").is_some_and(|c| {
            c.label
                .starts_with("Converted live by the server, 640 by 360")
        })
    });
    until("the place in what the server sends", || {
        v.find("video-at")
            .is_some_and(|c| c.label.starts_with("2:"))
    });
    until("its picture", || v.has_color(x, y, 80, 80));
    v.picture("05-video-lent");
    assert_eq!(held(), 1);
    v.press("quality-original");
    until("an empty converter", || held() == 0);
    until("the original at that place", || {
        v.find("quality-words")
            .is_some_and(|c| c.label.starts_with("Original, "))
            && v.find("video-at")
                .is_some_and(|c| c.label.starts_with("2:"))
    });
    // The time is a row of pictures once they are made. The one under the
    // pointer shows with its time.
    let film = v.wait_for("video-film");
    let moment = v.point(&film, "moment", "05-video-film").label;
    assert!(moment.starts_with("2:"), "{moment}");
    ok(&["trash", "/film.mp4"]);
    v.wait_gone("video-place");

    // The server downloads a ZIP file of the web into a new folder.
    let site = common::site::Site::start();
    let packed = drive_fetch::unzip::make::zip(&[
        drive_fetch::unzip::make::file("Harbour/plan.txt", b"the plan"),
        drive_fetch::unzip::make::file("Harbour/quay.txt", b"the quay"),
    ]);
    site.put(
        "/get/harbour.zip",
        common::site::Page {
            data: std::sync::Arc::new(packed.clone()),
            parts: true,
            ..Default::default()
        },
    );
    let stored = files.join("harbour.zip");
    fs::write(&stored, &packed).unwrap();
    let _fetcher = Fetcher::start(&w.service.url, fetch, true);
    until("the fetcher", || ok(&["fetch", "list"])["able"] == true);
    until("the offer", || {
        v.press("upload");
        let there = v.find("From a link").is_some();
        if !there {
            v.keys(&["Escape"]);
        }
        there
    });
    v.picture("05-link-menu");
    v.press("From a link");
    v.wait_for("Look at the link");
    v.write(&format!("{}/get/harbour.zip", site.url));
    v.picture("05-link");
    v.keys(&["Return"]);
    v.wait_for("Download and unzip");
    v.picture("05-link-found");
    v.press("link-folder");
    v.wait_for("Save here");
    v.picture("05-link-folder");
    v.press("modal-cancel");
    v.wait_for("Download and unzip");
    v.press("modal-ok");
    until("the folder", || names("/").contains(&"Harbour".to_string()));
    assert_eq!(names("/Harbour"), ["plan.txt", "quay.txt"]);
    v.wait_for("Harbour");
    ok(&["trash", "/Harbour"]);
    v.wait_gone("Harbour");
    // And one that is in the vault already.
    ok(&["upload", &s(&stored), "/", "--wait"]);
    v.wait_for("harbour.zip");
    v.press("harbour.zip");
    v.wait_for("side-unzip");
    v.picture("05-unzip-panel");
    v.press("side-unzip");
    v.wait_for("Let the server read it");
    v.picture("05-unzip");
    v.press("modal-ok");
    v.wait_for("link-folder");
    v.picture("05-unzip-found");
    v.press("modal-ok");
    until("the folder", || names("/").contains(&"Harbour".to_string()));
    assert_eq!(names("/Harbour"), ["plan.txt", "quay.txt"]);
    ok(&["trash", "/Harbour"]);
    ok(&["trash", "/harbour.zip"]);
    v.wait_gone("harbour.zip");

    // A photo that comes while the window is open gets its picture there.
    let late = files.join("late.png");
    fs::copy(&photo, &late).unwrap();
    ok(&["upload", &s(&late), "/", "--wait"]);
    v.wait_for("late.png");
    // Without a selection the upper half shows the folder as tiles.
    v.keys(&["Escape"]);
    let tile = v.wait_for("tile-1");
    let (x, y) = (tile.x as u32 - 40, tile.y as u32 - 60);
    until("the thumbnail", || v.has_color(x, y, 80, 60));
    v.picture("05-late");
    ok(&["trash", "/late.png"]);
    v.wait_gone("late.png");

    // By size downwards, and the upper half as a list.
    v.press("by-size");
    v.picture("05-sorted");
    v.press("view");
    v.picture("05-list");
    v.press("view");

    // Search in another case, and back.
    v.keys(&["ctrl+f"]);
    v.write("PHOTO");
    v.wait_for("matches");
    v.picture("06-search");
    // What is selected here, the middle button pastes in another field.
    v.keys(&["ctrl+a"]);
    v.write("Selected");
    v.press_twice("Search this vault");
    v.keys(&["Escape"]);

    // Into the folder and a new folder there, with the mouse.
    v.keys(&["Home", "Return"]);
    v.wait_for("This folder is empty");
    v.press("new-folder");
    v.write("Beach");
    v.picture("07-new-folder");
    v.keys(&["Return"]);
    until("the new folder", || names("/Holiday") == ["Beach"]);

    // Each folder on the way has a column, and one press opens another.
    v.press("row-0");
    v.wait_for("in-1-0");
    v.picture("07-columns");
    v.press("in-0-0");
    v.wait_gone("in-1-0");
    v.wait_for("in-0-0");
    v.press("root");
    v.wait_gone("in-0-0");
    for (name, shows) in [
        ("transfers", "clear-finished"),
        ("trash", "restore-0"),
        ("storage", "space"),
        ("devices", "Devices of this vault"),
        ("settings", "Recovery is ready"),
    ] {
        v.press(&format!("nav-{name}"));
        v.wait_for(shows);
        v.picture(&format!("08-{name}"));
    }
    v.reach("Name of the vault");
    v.press("Name of the vault");
    v.keys(&["ctrl+a", "BackSpace"]);
    v.middle_press("Name of the vault");
    v.keys(&["Return"]);
    v.press("root");
    v.wait_for("Selected");
    v.press("nav-settings");
    v.reach("Name of the vault");
    let head = d.cli(&["status"]).1["head"].as_u64();
    // The name of the vault, in its field.
    v.press("Name of the vault");
    v.keys(&["ctrl+a"]);
    v.write("Family files");
    v.keys(&["Return"]);
    until("the name", || d.cli(&["status"]).1["head"].as_u64() > head);

    // A bucket as a read path, with keys that go nowhere but the daemon.
    v.press("nav-storage");
    v.press("add-access");
    v.press("Use s3://");
    v.write(&s3.endpoint);
    v.keys(&["Tab"]);
    v.press("Access key");
    v.write(S3_ACCESS);
    v.keys(&["Tab"]);
    v.write(S3_SECRET);
    v.picture("08-bucket");
    v.keys(&["Return"]);
    until("the check of the bucket", || {
        let (_, r) = d.cli(&["access", "list"]);
        r["paths"].as_array().is_some_and(|p| {
            p.iter().any(|p| {
                p["source"].as_str().unwrap().starts_with("s3://")
                    && p["lastCheck"]["passed"] == true
            })
        })
    });
    v.picture("08-bucket-passed");
    for log in fs::read_dir(&home).unwrap() {
        let log = log.unwrap().path();
        if log.is_file() {
            let bytes = fs::read(&log).unwrap();
            let found = bytes
                .windows(S3_SECRET.len())
                .any(|b| b == S3_SECRET.as_bytes());
            assert!(!found, "the secret is in {}", log.display());
        }
    }
    v.press("nav-settings");

    let paths = drive_daemon::paths::Paths {
        state: home.join("state"),
        runtime: home.join("run"),
    };
    let view = |view: &str, params: serde_json::Value| {
        let ask = serde_json::json!({"op": "view", "view": view, "params": params});
        drive_daemon::ipc::call(&paths, ask).unwrap()
    };
    let view_op =
        |op: &str| drive_daemon::ipc::call(&paths, serde_json::json!({ "op": op })).unwrap();
    // A move whose name is taken asks, and keeps both.
    ok(&["upload", &s(&late), "/", "--wait"]);
    let twin = files.join("twin");
    fs::create_dir_all(&twin).unwrap();
    fs::write(twin.join("late.png"), b"another").unwrap();
    ok(&["upload", &s(&twin.join("late.png")), "/Holiday", "--wait"]);
    v.press("root");
    v.right_press("late.png");
    v.press("Move to a folder");
    v.write("Holi");
    v.keys(&["Return"]);
    v.wait_for("both");
    v.picture("08-taken");
    v.press("both");
    let lates = |path: &str| names(path).iter().filter(|n| n.starts_with("late")).count();
    until("both in the folder", || {
        lates("/Holiday") == 2 && lates("/") == 0
    });

    // What comes back from the trash beside its namesake gets a number.
    ok(&["upload", &s(&late), "/", "--wait"]);
    v.press("nav-trash");
    v.press("restore-0");
    v.wait_for("modal-ok");
    v.picture("08-back");
    v.press("modal-ok");
    until("both at the top", || lates("/") == 2);
    v.wait_gone("modal-ok");
    v.press("empty-trash");
    v.picture("08-empty-trash");
    v.press("modal-ok");
    v.wait_gone("purge-0");
    until("the empty trash", || {
        let r = view("trashList", serde_json::json!({}));
        r["items"].as_array().is_some_and(|i| i.is_empty())
    });

    // One old version goes for good, and the current one stays.
    let note = files.join("notes.txt");
    ok(&["upload", &s(&note), "/", "--wait"]);
    fs::write(&note, b"other notes\n").unwrap();
    ok(&[
        "upload",
        &s(&note),
        "/",
        "--wait",
        "--on-collision",
        "version",
    ]);
    let root = view("folder", serde_json::json!({}));
    let entries = root["entries"].as_array().unwrap();
    let id = entries.iter().find(|e| e["name"] == "notes.txt").unwrap()["id"].clone();
    v.press("nav-recent");
    v.wait_for("notes.txt");
    v.picture("08-recent");
    v.right_press("notes.txt");
    v.press("Version history");
    v.press("version-purge-1");
    v.picture("08-old-version");
    v.press("modal-ok");
    until("the old version gone", || {
        let r = view("versions", serde_json::json!({ "id": id }));
        r["versions"]
            .as_array()
            .is_some_and(|x| x.len() == 2 && x[0]["purged"] == false && x[1]["purged"] == true)
    });

    // The limit for earlier versions: a look at what would go changes
    // nothing, and the button that names it takes the version for good.
    for words in ["third notes\n", "fourth notes\n"] {
        fs::write(&note, words).unwrap();
        ok(&[
            "upload",
            &s(&note),
            "/",
            "--wait",
            "--on-collision",
            "version",
        ]);
    }
    let gone = || -> Vec<bool> {
        let r = view("versions", serde_json::json!({ "id": id }));
        let list = r["versions"].as_array().unwrap();
        list.iter().map(|x| x["purged"] == true).collect()
    };
    assert_eq!(gone(), [false, false, false, true]);
    v.press("nav-settings");
    // One owner device: the notice leads to the devices.
    v.press("second-owner");
    v.wait_for("Devices of this vault");
    v.press("nav-settings");
    v.reach("Every version of every file stays.");
    v.reach("version-limit");
    v.press("version-limit");
    v.press("keep-last");
    v.write("2");
    v.keys(&["Return"]);
    let what = v.wait_for("gone-0");
    assert!(
        what.label.starts_with("/notes.txt: 1 version, "),
        "{what:?}"
    );
    v.picture("08-limit");
    let button = v.wait_for("modal-ok");
    assert_eq!(button.label, "Delete 1 version forever");
    // Enter does not confirm it, and so far there is no rule.
    v.keys(&["Return"]);
    let rule = || view_op("version-limit")["rule"].clone();
    assert_ne!(rule()["keep"], "last", "{}", rule());
    assert_eq!(gone(), [false, false, false, true]);
    v.press("modal-ok");
    until("the version beyond the limit gone", || {
        gone() == [false, false, true, true]
    });
    v.wait_gone("modal-ok");
    assert_eq!((&rule()["keep"], &rule()["n"]), (&"last".into(), &2.into()));
    v.wait_for("The last 2 versions of each file stay.");
    v.picture("08-limited");

    // A cleanup says what it would do, or that there is nothing.
    v.press("nav-storage");
    v.reach("plan");
    v.press("plan");
    v.wait_for("modal-ok");
    v.picture("08-cleanup");
    v.keys(&["Escape"]);
    let plans = view_op("gc-list");
    assert_eq!(plans["plans"].as_array().map(Vec::len), Some(0), "{plans}");

    // A click on a notice of the daemon opens the transfers in this window.
    let st = Command::new(&bin)
        .args(["--page", "transfers"])
        .env("DRIVE_HOME", &home)
        .status();
    assert!(st.unwrap().success());
    v.wait_for("clear-finished");

    // A large folder says how far it is, and stops before anything is sent.
    let much = files.join("much");
    fs::create_dir_all(&much).unwrap();
    for n in 0..3000 {
        fs::write(much.join(format!("{n}.txt")), b"small").unwrap();
    }
    v.press("root");
    v.wait_for("new-folder");
    let (jobs, before) = (view_op("jobs"), names("/"));
    // The free place below the rows of the open column.
    drop_files(&v.display, (1100, 640), &[&much]);
    until("the walk", || hold.exists());
    v.wait_for("Preparing 3000 files in 1 folder");
    v.picture("08-preparing");
    v.press("stop-gather");
    v.wait_for("Stopping…");
    d.rounds("turn", 2);
    fs::remove_file(&hold).unwrap();
    v.wait_gone("gather");
    d.rounds("turn", 2);
    assert_eq!(names("/"), before);
    assert_eq!(view_op("jobs")["jobs"], jobs["jobs"]);
    v.press("nav-settings");

    // Another server: the vault is set aside, and comes back locked.
    v.picture("08-named");
    v.wheel(700, 500, 20);
    v.press("leave");
    v.picture("08-leave");
    v.press("modal-ok");
    until("the way out", || {
        let (code, s) = d.cli(&["status"]);
        code == 0 && s["vault"].is_null()
    });
    v.wait_for("kept-0");
    v.picture("08-aside");
    v.press("kept-0");
    until("the way back", || {
        let (code, s) = d.cli(&["status"]);
        code == 0 && s["vault"].is_string()
    });
    v.wait_for("Unlock passphrase");
    v.write("window passphrase");
    v.keys(&["Return"]);
    until("the unlock after the way back", || !locked());
    v.wait_for("notes.txt");

    // Lock from the sidebar: the daemon is locked and stays up.
    v.press("nav-lock");
    until("the lock", locked);
    v.picture("09-locked-again");

    // Another computer joins: its window copies the code, and the owner
    // pastes it into the window of this computer.
    let other = w.dir.path().join("other");
    let e = DaemonProc::spawn(&drive, &other, "");
    ok(&["unlock", "--passphrase-file", &s(&pass)]);
    let (code, r) = e.cli(&[
        "pair",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&token),
        "--passphrase-file",
        &s(&pass),
        "--label",
        "other computer",
    ]);
    assert_eq!(code, 0, "{r}");
    drop(v);
    let mut v = Screen::open(&bin, &tool, &other);
    v.picture("10-code");
    v.press("copy-code");
    v.picture("11-copied");
    v.above(&bin, &home);
    // The foot has its places once the space and the asking device show.
    v.wait_for("nav-storage");
    v.wait_for("1 device waits");
    v.press("nav-devices");
    v.wait_for("approve-0");
    v.picture("12-asks");
    v.press("approve-0");
    v.keys(&["ctrl+v"]);
    v.picture("13-pasted");
    v.keys(&["Tab"]);
    v.write("other computer");
    v.keys(&["Return"]);
    // The window of the other computer ends the joining by itself.
    until("the pairing", || e.cli(&["status"]).1["head"].is_number());
    v.picture("14-approved");
}
