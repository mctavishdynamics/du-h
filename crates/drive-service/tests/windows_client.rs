//! The daemon and the command line of Windows against the service of this
//! computer, in wine. Set `DRIVE_TEST_WINDOWS_CLIENT` to a `drive.exe`; see
//! docs/PLATFORMS.md. Wine is not Windows: this shows that the programs work
//! together, not what Windows itself allows or refuses. Needs
//! DRIVE_TEST_DATABASE_URL.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::*;

/// The path as the programs of Windows see it.
fn z(p: impl AsRef<Path>) -> String {
    format!("Z:{}", p.as_ref().display())
}

struct Pc {
    d: DaemonProc,
}

impl Pc {
    fn ok(&self, args: &[&str]) -> serde_json::Value {
        let (code, v) = self.d.cli(args);
        assert_eq!(code, 0, "{args:?}: {v}\n{}", self.log());
        v
    }

    fn refused(&self, args: &[&str]) -> String {
        let (code, v) = self.d.cli(args);
        assert_ne!(code, 0, "{args:?}: {v}");
        v["error"].as_str().unwrap_or_default().to_string()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.d.home.join("daemon.log")).unwrap_or_default()
    }
}

#[test]
fn the_programs_of_windows_keep_and_give_back_files() {
    let Some(exe) = std::env::var_os("DRIVE_TEST_WINDOWS_CLIENT") else {
        // It is no part of the ordinary tests: it needs another build.
        eprintln!("no Windows client was built, so this shows nothing: see docs/PLATFORMS.md");
        return;
    };
    let Some(w) = World::new() else {
        return skip("DRIVE_TEST_DATABASE_URL is not set");
    };
    let dir = w.dir.path().to_path_buf();
    let bin = dir.join("drive-in-wine");
    let exe = exe.to_str().unwrap();
    fs::write(
        &bin,
        format!("#!/bin/sh\nexport DRIVE_HOME=\"Z:$DRIVE_HOME\"\nexec wine '{exe}' \"$@\"\n"),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    // The first program starts the helpers of wine, which keep its output
    // open for as long as they live. This one has none that is read.
    let none = std::process::Stdio::null;
    let first = std::process::Command::new(&bin)
        .arg("--version")
        .stdout(none())
        .stderr(none())
        .status();
    assert!(first.unwrap().success(), "{exe} does not start");
    fs::write(dir.join("token"), w.idp.token("owner")).unwrap();
    fs::write(dir.join("pass"), "a passphrase\n").unwrap();
    let mut pc = Pc {
        d: DaemonProc::spawn(&bin, &dir.join("pc"), ""),
    };
    let (token, pass, kit) = (z(dir.join("token")), z(dir.join("pass")), dir.join("kit"));
    let kit_out = z(&kit);
    pc.ok(&[
        "create-vault",
        "--service",
        &w.service.url,
        "--token-file",
        &token,
        "--passphrase-file",
        &pass,
        "--kit-out",
        &kit_out,
    ]);

    // Several segments, and names that are not of one alphabet.
    let data = sample(5_000_000, "windows");
    let from = dir.join("Häuser und 家.bin");
    fs::write(&from, &data).unwrap();
    pc.ok(&["mkdir", "/Fotos"]);
    pc.ok(&["upload", &z(&from), "/Fotos", "--wait"]);
    let to = dir.join("back");
    fs::create_dir(&to).unwrap();
    pc.ok(&["download", "/Fotos/Häuser und 家.bin", &z(&to), "--wait"]);
    assert!(fs::read(to.join("Häuser und 家.bin")).unwrap() == data);

    // Another daemon does not get the same folders.
    let second = std::process::Command::new(&bin)
        .arg("daemon")
        .env("DRIVE_HOME", &pc.d.home)
        .output()
        .unwrap();
    assert!(!second.status.success());

    // A folder of the person and the vault become the same, both ways.
    let folder = dir.join("Synced");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("here.txt"), "from the computer").unwrap();
    pc.ok(&["sync", "add", &z(&folder), "/Synced"]);
    until("the file is in the vault", || {
        pc.d.cli(&["ls", "/Synced"])
            .1
            .to_string()
            .contains("here.txt")
    });
    let more = dir.join("there.txt");
    fs::write(&more, "from the vault").unwrap();
    pc.ok(&["upload", &z(&more), "/Synced", "--wait"]);
    until("the file is in the folder", || {
        fs::read(folder.join("there.txt")).is_ok_and(|b| b == b"from the vault")
    });

    // What this system lacks says so.
    let why = pc.refused(&["mount", &z(dir.join("mounted"))]);
    assert!(why.contains("cannot be mounted on Windows"), "{why}");

    // A lock closes the vault, also over a new start of the daemon.
    pc.ok(&["lock"]);
    pc.refused(&["ls", "/"]);
    pc.d.restart("");
    pc.ok(&["unlock", "--passphrase-file", &pass]);
    assert!(pc.ok(&["ls", "/Fotos"]).to_string().contains("Häuser"));

    // What it wrote is a vault like every other.
    let out = restore_all(&w, &kit);
    let all = restored(&out);
    assert!(all.values().any(|b| *b == data), "{:?}", all.keys());
}
