//! The guide for the owner, docs/GUIDE.md: the commands of its recovery
//! drill do what it says, and the web app shows it under Help. Needs
//! DRIVE_TEST_DATABASE_URL, and for the page Firefox and a build of web/app.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The commands of the part of the guide with this title, in order.
fn commands(title: &str) -> Vec<String> {
    let guide = fs::read_to_string(repository().join("docs/GUIDE.md")).unwrap();
    let part = guide
        .split("\n## ")
        .find(|p| p.starts_with(title))
        .unwrap_or_else(|| panic!("the guide has no part {title:?}"));
    let blocks = part.split("```sh\n").skip(1);
    blocks
        .map(|b| b.split("```").next().unwrap().trim().to_string())
        .collect()
}

/// A vault with a folder and an earlier version goes through the drill with
/// what the guide asks for: the folder of the download, the kit as
/// `vault.kit`, and a copy of the storage.
#[test]
fn the_commands_of_the_yearly_drill_work_as_written() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let desk = Desk::new(&w);
    let photos = PathBuf::from(desk.folder("Photos"));
    fs::create_dir(photos.join("2024")).unwrap();
    fs::write(photos.join("2024/beach.jpg"), sample(1_300_000, "beach")).unwrap();
    fs::write(photos.join("cat.jpg"), sample(40_000, "cat")).unwrap();
    let from = desk.at("Photos");
    desk.ok(&["upload", &from, "/", "--wait"]);
    fs::write(photos.join("cat.jpg"), sample(40_001, "a newer cat")).unwrap();
    desk.ok(&["upload", &from, "/", "--changed", "--wait"]);
    let other = desk.file("letter.txt", b"not in the folder");
    desk.ok(&["upload", &other, "/", "--wait"]);

    let folder = w.dir.path().join("recovery-reader");
    let programs = folder.join("linux-x86_64");
    fs::create_dir_all(&programs).unwrap();
    fs::copy(reader(), programs.join("drive-recover")).unwrap();
    fs::copy(desk.at("kit"), folder.join("vault.kit")).unwrap();
    let path = format!(
        "{}:{}",
        desk.d.bin.parent().unwrap().display(),
        std::env::var("PATH").unwrap()
    );
    let run = |command: &str| {
        let command = command.replace("/path/to/copy", &w.target.display().to_string());
        let out = Command::new("bash")
            .args(["-ec", &command])
            .current_dir(&folder)
            .env("PATH", &path)
            .env("DRIVE_HOME", &desk.d.home)
            .output()
            .unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), said)
    };
    let all = commands("Once a year: the recovery drill");
    let [short, verify, restore, compare, delete] = &all[..] else {
        panic!("the drill has other commands now: {all:#?}");
    };
    let works = |command: &str| {
        let (ok, said) = run(command);
        assert!(ok, "{command}\n{said}");
        said
    };
    // The short one, with a read path of this computer.
    let copy = w.target.display().to_string();
    desk.ok(&["access", "add", "copy", "--source", &copy]);
    let said = works(&short.replace("/path/to/vault.kit", &desk.at("kit")));
    assert!(said.contains("sample"), "{said}");
    let said = works(verify);
    assert!(said.contains("outcome: complete"), "{said}");
    works(restore);
    let got = restored(&folder.join("drill"));
    let names: Vec<&String> = got.keys().filter(|k| k.contains("jpg")).collect();
    assert_eq!(names, ["Photos/2024/beach.jpg", "Photos/cat.jpg"]);
    assert_eq!(got["Photos/cat.jpg"], sample(40_001, "a newer cat"));
    works(compare);
    // The comparison is a real one.
    fs::write(folder.join("drill/Photos/cat.jpg"), sample(40_001, "x")).unwrap();
    let (ok, said) = run(compare);
    assert!(!ok && said.contains("cat.jpg"), "{said}");
    works(delete);
    let left: Vec<_> = fs::read_dir(&folder).unwrap().flatten().collect();
    assert_eq!(left.len(), 1, "only the program is left: {left:?}");
}

/// Every command in the guide is one that the programs have, with the
/// options that it names.
#[test]
fn every_command_of_the_guide_exists() {
    let guide = fs::read_to_string(repository().join("docs/GUIDE.md")).unwrap();
    let blocks = guide.split("```sh\n").skip(1);
    let lines = blocks.flat_map(|b| b.split("```").next().unwrap().lines());
    let mut seen = 0;
    for line in lines.map(str::trim) {
        let Some(rest) = line.strip_prefix("drive ") else {
            continue;
        };
        seen += 1;
        // The words before the first value name the command.
        let mut names: Vec<&str> = Vec::new();
        let bin = workspace_bin("drive-daemon", "drive");
        let mut help = String::new();
        for word in rest.split(' ') {
            let mut args = names.clone();
            args.push(word);
            args.push("--help");
            let plain = word.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
            let out = plain.then(|| Command::new(&bin).args(&args).output().unwrap());
            let Some(out) = out.filter(|o| o.status.success()) else {
                break;
            };
            let text = String::from_utf8(out.stdout).unwrap();
            let known = names.is_empty() || help.contains(&format!("\n  {word} "));
            if !known {
                break;
            }
            help = text;
            names.push(word);
        }
        assert!(!names.is_empty(), "no command: {line}");
        for option in rest.split(' ').filter(|w| w.starts_with("--")) {
            assert!(help.contains(option), "{names:?} has no {option}: {line}");
        }
    }
    assert!(seen > 15, "{seen} commands");
}

/// Help is there before the sign-in and in an open vault, in light and dark.
#[test]
fn the_web_app_shows_the_guide_under_help() {
    let app = repository().join("web/app");
    let dist = app.join("dist");
    if !dist.join("help.html").exists() || !app.join("node_modules/puppeteer-core").exists() {
        skip("web/app is not built");
        return;
    }
    if !Path::new("/usr/bin/firefox").exists() {
        skip("Firefox is missing");
        return;
    }
    let web = format!(
        "pairing_seconds = 120\n\n[web]\nroot = \"{}\"\npublic_url = \"{{url}}\"\nclient_id = \"drive-web\"\nclient_secret = \"web secret\"\n",
        dist.canonicalize().unwrap().display()
    );
    let Some(w) = World::configured("", &web) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    for dark in ["", "1"] {
        let mut node = Command::new("node");
        node.arg(app.join("test/help.mjs"))
            .arg(&w.service.url)
            .arg(w.dir.path().join(format!("browser{dark}")));
        if !dark.is_empty() {
            node.env("DARK", dark);
        }
        assert!(node.status().unwrap().success(), "help.mjs failed");
    }
}
