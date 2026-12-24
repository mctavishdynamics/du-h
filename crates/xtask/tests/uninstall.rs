//! Removing the client of one user, in an empty home with a `systemctl`
//! that only notes what it is asked.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn files_below(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            found.extend(files_below(&p));
        } else {
            found.push(p);
        }
    }
    found
}

#[test]
fn only_the_state_stays() {
    let top = std::env::temp_dir().join(format!("drive-uninstall-{}", std::process::id()));
    let (home, tools) = (top.join("home"), top.join("tools"));
    let put = |p: PathBuf, text: &str| {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    for f in [
        ".local/bin/drive",
        ".local/bin/drive-desktop",
        ".config/systemd/user/drive-daemon.service",
        ".local/share/applications/drive.desktop",
        ".local/share/icons/hicolor/scalable/apps/drive.svg",
        ".local/state/drive/keystore",
    ] {
        put(home.join(f), "x");
    }
    let asked = top.join("asked");
    put(
        tools.join("systemctl"),
        &format!("#!/bin/sh\necho \"$@\" >> {}\n", asked.display()),
    );
    fs::set_permissions(tools.join("systemctl"), fs::Permissions::from_mode(0o755)).unwrap();
    let run = || {
        let out = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .arg("uninstall-desktop")
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &tools)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let said = run();
    let state = home.join(".local/state/drive");
    assert!(said.contains(&state.display().to_string()), "{said}");
    assert_eq!(files_below(&home), [state.join("keystore")]);
    let asked = fs::read_to_string(&asked).unwrap();
    assert!(
        asked.contains("--user disable --now --quiet drive-daemon.service"),
        "{asked}"
    );
    // Again there is nothing to do, and that is no failure.
    run();
    fs::remove_dir_all(top).unwrap();
}
