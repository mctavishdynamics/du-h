//! Shared folders on the computers of an owner and of invited people, with
//! the daemon and its command line: several vaults beside each other, moves
//! between them, and the one offline kit that reaches everything.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::*;
use serde_json::Value;

const KITS: &str = "/Recovery keys of shared folders";

/// A computer of one account.
struct Computer {
    d: DaemonProc,
    token: String,
    pass: String,
    dir: PathBuf,
    url: String,
}

impl Computer {
    fn new(w: &World, who: &str, name: &str) -> Self {
        let dir = w.dir.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, text: &str| {
            fs::write(dir.join(name), text).unwrap();
            dir.join(name).display().to_string()
        };
        Self {
            token: file("token", &w.idp.token(who)),
            pass: file("pass", &format!("the passphrase of {name}\n")),
            d: DaemonProc::spawn(
                &workspace_bin("drive-daemon", "drive"),
                &dir.join("home"),
                "",
            ),
            url: w.service.url.clone(),
            dir,
        }
    }

    fn file(&self, name: &str, bytes: &[u8]) -> String {
        fs::write(self.dir.join(name), bytes).unwrap();
        self.dir.join(name).display().to_string()
    }

    #[track_caller]
    fn ok(&self, args: &[&str]) -> Value {
        let (code, v) = self.d.cli(args);
        assert_eq!(code, 0, "{args:?}: {v}");
        v
    }

    #[track_caller]
    fn refused(&self, args: &[&str]) -> String {
        let (code, v) = self.d.cli(args);
        assert_ne!(code, 0, "{args:?}: {v}");
        v["error"].as_str().unwrap_or("").to_string()
    }

    fn vault(&self) -> String {
        let kit = self.dir.join("vault.kit").display().to_string();
        let v = self.ok(&[
            "create-vault",
            "--service",
            &self.url,
            "--token-file",
            &self.token,
            "--passphrase-file",
            &self.pass,
            "--kit-out",
            &kit,
            "--label",
            "desk",
        ]);
        v["vault"].as_str().unwrap().to_string()
    }

    fn unlock(&self) {
        self.ok(&["unlock", "--passphrase-file", &self.pass]);
    }

    fn create(&self, name: &str) -> String {
        let v = self.ok(&["share", "create", name, "--passphrase-file", &self.pass]);
        assert!(
            v["kitProblem"].is_null() && v["nameProblem"].is_null(),
            "{v}"
        );
        v["vault"].as_str().unwrap().to_string()
    }

    fn folder(&self, vault: &str) -> Value {
        let s = self.ok(&["status"]);
        let mut all = s["shared"].as_array().unwrap().iter();
        all.find(|f| f["vault"] == vault)
            .cloned()
            .unwrap_or_default()
    }

    #[track_caller]
    fn wait_folder(&self, vault: &str, state: &str) -> Value {
        until_ok(&format!("the folder is {state}"), || {
            let f = self.folder(vault);
            let there = f["state"] == state && (state != "here" || f["online"] == true);
            if there {
                Ok(f)
            } else {
                Err(f.to_string())
            }
        })
    }

    fn put(&self, shared: Option<&str>, name: &str, bytes: &[u8], to: &str) {
        let f = self.file(name, bytes);
        let mut args = shared.map_or(vec![], |s| vec!["--in", s]);
        args.extend(["upload", &f, to, "--wait"]);
        self.ok(&args);
    }

    fn names(&self, shared: Option<&str>, path: &str) -> Vec<String> {
        let mut args = shared.map_or(vec![], |s| vec!["--in", s]);
        args.extend(["ls", path]);
        let v = self.ok(&args);
        let mut names: Vec<String> = v["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap().to_string())
            .collect();
        names.sort();
        names
    }

    fn refresh(&self, vault: &str) {
        self.d.cli(&["--in", vault, "devices"]);
    }

    /// Asks to join with a code, and lets the owner type what it shows.
    fn join(&self, owner: &Computer, vault: &str, code: &str) {
        let r = self.ok(&[
            "share",
            "join",
            code,
            "--service",
            &self.url,
            "--token-file",
            &self.token,
            "--passphrase-file",
            &self.pass,
            "--label",
            "laptop",
        ]);
        assert_eq!(r["vault"], vault);
        assert_eq!(self.folder(vault)["fingerprint"], r["fingerprint"]);
        let (request, shown) = (
            r["request"].as_str().unwrap(),
            r["fingerprint"].as_str().unwrap(),
        );
        let approve = |code: &str| {
            owner.d.cli(&[
                "--in", vault, "approve", request, "--code", code, "--label", "laptop",
            ])
        };
        let other = if shown.starts_with('A') { "B" } else { "A" };
        assert_ne!(approve(&format!("{other}{}", &shown[1..])).0, 0);
        assert_eq!(self.folder(vault)["state"], "joining");
        let (code, v) = approve(shown);
        assert_eq!(code, 0, "{v}");
        self.wait_folder(vault, "here");
    }

    fn invite(&self, vault: &str, name: &str, role: &str) -> String {
        let v = self.ok(&["share", "invite", vault, name, "--role", role]);
        v["code"].as_str().unwrap().to_string()
    }
}

#[test]
fn shared_folders_stand_beside_the_own_vault() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let owner = Computer::new(&w, "owner", "owner");
    let own = owner.vault();
    owner.put(None, "private.txt", b"mine alone", "/");
    let state = owner.dir.join("home/state");
    let settings = fs::read(state.join("settings.json")).unwrap();

    // The first one needs the passphrase that opens this computer.
    let e = owner.refused(&["share", "create", "Trip"]);
    assert!(!e.is_empty());
    let wrong = owner.file("wrong", b"not it\n");
    owner.refused(&["share", "create", "Trip", "--passphrase-file", &wrong]);
    let trip = owner.create("Trip");
    let books = owner.create("Books");
    // What was here before stays as it was.
    assert_eq!(fs::read(state.join("settings.json")).unwrap(), settings);
    assert_eq!(owner.ok(&["status"])["vault"], own.as_str());
    assert_eq!(
        owner.names(None, "/"),
        ["Recovery keys of shared folders", "private.txt"]
    );
    assert_eq!(owner.names(None, KITS).len(), 2);
    let f = owner.folder(&trip);
    assert_eq!((&f["name"], &f["mine"]), (&"Trip".into(), &true.into()));

    // A person without a vault of their own.
    let anna = Computer::new(&w, "anna", "anna");
    let code = owner.invite(&trip, "Anna", "contribute");
    anna.join(&owner, &trip, &code);
    let read = owner.invite(&books, "Anna", "read");
    anna.join(&owner, &books, &read);
    assert!(anna.ok(&["status"])["vault"].is_null());
    let f = anna.folder("");
    assert!(f.is_null());
    let f = anna.folder(&trip);
    assert_eq!(
        (&f["role"], &f["mayChange"]),
        (&"contribute".into(), &true.into())
    );
    assert_eq!(anna.folder(&books)["mayChange"], false);

    // Before the first upload the person learns who can recover it.
    let letter = anna.file("letter.txt", b"from anna");
    let e = anna.refused(&["--in", "Trip", "upload", &letter, "/", "--wait"]);
    assert!(
        e.contains("covered by the recovery key of its owner"),
        "{e}"
    );
    assert!(anna.names(Some("Trip"), "/").is_empty());
    anna.ok(&["share", "understood", "Trip"]);
    anna.put(Some("Trip"), "letter.txt", b"from anna", "/");
    owner.refresh(&trip);
    assert_eq!(owner.names(Some("Trip"), "/"), ["letter.txt"]);
    let into = owner.dir.join("got");
    fs::create_dir(&into).unwrap();
    owner.ok(&[
        "--in",
        "Trip",
        "download",
        "/letter.txt",
        &into.display().to_string(),
        "--wait",
    ]);
    assert_eq!(fs::read(into.join("letter.txt")).unwrap(), b"from anna");
    // A reader changes nothing.
    anna.refused(&["--in", "Books", "mkdir", "/x"]);
    let people = owner.ok(&["share", "people", "Trip"]);
    assert_eq!(people["people"][0]["name"], "Anna", "{people}");
    assert_eq!(people["people"][0]["devices"][0]["label"], "laptop");

    // One lock and one unlock for everything, also after a new start.
    let (mut owner, mut anna) = (owner, anna);
    for c in [&mut owner, &mut anna] {
        c.ok(&["lock"]);
        assert_eq!(c.folder(&trip)["locked"], true);
        c.refused(&["--in", &trip, "ls", "/"]);
        c.d.restart("");
        assert_eq!(c.folder(&trip)["locked"], true);
        c.refused(&["unlock", "--passphrase-file", &wrong]);
        c.unlock();
        c.wait_folder(&trip, "here");
        c.wait_folder(&books, "here");
        assert_eq!(c.names(Some("Trip"), "/"), ["letter.txt"]);
    }

    // The removal takes that folder alone.
    owner.ok(&["share", "remove", "Trip", "Anna", "--yes"]);
    anna.refresh(&trip);
    anna.wait_folder(&trip, "removed");
    let gone = anna.dir.join("home/state/shared").join(&trip);
    assert!(!gone.join("keystore.sealed").exists());
    assert!(!gone.join("vault.cache").exists());
    assert_eq!(anna.folder(&books)["state"], "here");
    assert!(anna.names(Some("Books"), "/").is_empty());
    assert_eq!(fs::read(anna.dir.join("letter.txt")).unwrap(), b"from anna");
    anna.ok(&["share", "forget", &trip]);
    assert!(!gone.exists());
    // The code of an invitation works once.
    let e = anna.refused(&["share", "join", &code]);
    assert!(e.contains("invitation"), "{e}");
    // A person leaves; the owner sees that the devices are left to remove.
    anna.ok(&["share", "leave", &books, "--yes"]);
    assert!(anna.ok(&["status"])["shared"]
        .as_array()
        .unwrap()
        .is_empty());
    let people = owner.ok(&["share", "people", "Books"]);
    assert_eq!(people["people"][0]["mustRemove"], true, "{people}");
}

#[test]
fn a_change_of_the_passphrase_and_a_vault_set_aside_take_the_folders_along() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let mut c = Computer::new(&w, "owner", "owner");
    let own = c.vault();
    let trip = c.create("Trip");
    let new = c.file("new", b"another passphrase\n");
    c.ok(&[
        "change-passphrase",
        "--passphrase-file",
        &c.pass,
        "--new-passphrase-file",
        &new,
    ]);
    c.d.restart("");
    c.refused(&["unlock", "--passphrase-file", &c.pass]);
    c.pass = new;
    c.unlock();
    c.wait_folder(&trip, "here");

    c.ok(&["set-aside"]);
    assert!(c.ok(&["status"])["shared"].as_array().unwrap().is_empty());
    c.ok(&["use-vault", &own[..8]]);
    c.unlock();
    c.wait_folder(&trip, "here");
}

#[test]
fn a_move_survives_a_stop_at_every_point() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let mut c = Computer::new(&w, "owner", "owner");
    c.vault();
    let trip = c.create("Trip");
    let anna = Computer::new(&w, "anna", "anna");
    anna.join(&c, &trip, &c.invite(&trip, "Anna", "read"));
    let plain = sample(2 * 1024 * 1024 + 5, "a photo");
    let points = [
        "move-after-copy",
        "move-step",
        "move-before-trash",
        "move-after-trash",
    ];
    for (n, point) in points.iter().enumerate() {
        let from = format!("/Album {n}");
        c.ok(&["mkdir", &from]);
        c.put(None, "one.bin", &plain, &from);
        c.put(None, "two.txt", b"two", &from);
        // Without a person nothing starts, and the answer names who gains it.
        let e = c.refused(&["share", "move", &from, "--to", "Trip"]);
        assert!(e.contains("Gains access: Anna (read)"), "{e}");
        c.d.restart(point);
        c.unlock();
        c.wait_folder(&trip, "here");
        c.ok(&["share", "move", &from, "--to", "Trip", "--yes"]);
        assert_eq!(c.d.expect_exit(), 87, "{point}");
        c.d.restart("");
        c.unlock();
        until_ok(&format!("the move ends after {point}"), || {
            let m = c.ok(&["share", "moves"])["moves"][n].clone();
            let all = c.ok(&["share", "moves"])["moves"].clone();
            let open = all
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["state"] != "complete");
            if open || m.is_null() {
                Err(all.to_string())
            } else {
                Ok(())
            }
        });
        // Once, with everything, and the source is in the trash.
        assert_eq!(c.names(Some("Trip"), "/").len(), n + 1);
        assert_eq!(c.names(Some("Trip"), &from), ["one.bin", "two.txt"]);
        assert!(!c.names(None, "/").contains(&format!("Album {n}")));
        let trash = c.ok(&["trash-list"]);
        assert_eq!(trash["items"].as_array().unwrap().len(), n + 1, "{trash}");
    }
    anna.refresh(&trip);
    let into = anna.dir.join("got");
    fs::create_dir(&into).unwrap();
    anna.ok(&[
        "--in",
        "Trip",
        "download",
        "/Album 0/one.bin",
        &into.display().to_string(),
        "--wait",
    ]);
    assert_eq!(fs::read(into.join("one.bin")).unwrap(), plain);

    // A folder of the own vault becomes a shared one, and goes back.
    c.ok(&["mkdir", "/Garden"]);
    c.put(None, "plan.txt", b"roses", "/Garden");
    let r = c.ok(&["share", "create", "Garden", "--from", "/Garden"]);
    let garden = r["vault"].as_str().unwrap();
    until("the folder moved", || {
        c.names(None, "/") == ["Recovery keys of shared folders"]
    });
    assert_eq!(c.names(Some(garden), "/"), ["plan.txt"]);
    c.ok(&[
        "--in",
        garden,
        "share",
        "move",
        "/plan.txt",
        "--to",
        "own",
        "--yes",
        "--wait",
    ]);
    assert!(c.names(None, "/").contains(&"plan.txt".to_string()));
    assert!(c.names(Some(garden), "/").is_empty());
}

fn kit_of(out: &Path, vault: &str, epoch: u64) -> PathBuf {
    let mark = format!("({}, key {epoch}).kit", &vault[..12]);
    let list = fs::read_dir(out.join(&KITS[1..])).unwrap();
    let mut files = list.map(|e| e.unwrap().path());
    files
        .find(|p| p.display().to_string().ends_with(&mark))
        .unwrap_or_else(|| panic!("no kit {mark}"))
}

#[test]
fn the_one_offline_kit_reaches_the_shared_folder() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let mut c = Computer::new(&w, "owner", "owner");
    c.vault();
    let trip = c.create("Trip");
    c.put(Some("Trip"), "before.txt", b"before", "/");

    // A new key of the shared folder, with a stop once its kit is stored.
    c.d.restart("share-kit-stored");
    c.unlock();
    c.wait_folder(&trip, "here");
    c.d.cli(&["share", "new-recovery-key", "Trip"]);
    assert_eq!(c.d.expect_exit(), 87);
    c.d.restart("");
    c.unlock();
    c.wait_folder(&trip, "here");
    c.ok(&["share", "new-recovery-key", "Trip"]);
    assert_eq!(c.names(None, KITS).len(), 2);
    c.put(Some("Trip"), "after.txt", b"after", "/");

    // Everything on this computer is lost. The kit of the own vault is left.
    let main = c.dir.join("vault.kit");
    drop(c);
    type Restore = fn(&World, &Path) -> Option<PathBuf>;
    let readers: [Restore; 2] = [|w, k| Some(restore_all(w, k)), restore_all_with_go];
    for restore in readers {
        let Some(out) = restore(&w, &main) else {
            continue;
        };
        let shared = restore(&w, &kit_of(&out, &trip, 2)).unwrap();
        assert_eq!(fs::read(shared.join("before.txt")).unwrap(), b"before");
        assert_eq!(fs::read(shared.join("after.txt")).unwrap(), b"after");
        assert!(!shared.join(&KITS[1..]).exists());
    }
}
