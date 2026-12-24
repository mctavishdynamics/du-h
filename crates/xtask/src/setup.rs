//! The test of deploy/setup.sh with a stub of docker.

use std::fs;
use std::path::Path;
use std::process::Command;

const DOCKER: &str = r#"#!/bin/sh
echo "$*" >>"$STUB/calls"
case "$*" in
  "network inspect edge") [ -e "$STUB/edge" ] ;;
  "network create edge") touch "$STUB/edge" ;;
  "network inspect edge --format"*) printf 'fd00::/64\n172.30.0.0/16\n' ;;
esac
"#;

#[test]
fn the_shared_setup_changes_nothing_the_second_time() {
    let dir = std::env::temp_dir().join(format!("drive-xtask-setup-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let (stub, folder) = (dir.join("stub"), dir.join("drive"));
    fs::create_dir_all(&stub).unwrap();
    fs::create_dir_all(&folder).unwrap();
    let deploy = crate::root().join("deploy");
    for f in ["setup.sh", "service.toml.example"] {
        fs::copy(deploy.join(f), folder.join(f)).unwrap();
    }
    fs::write(stub.join("docker"), DOCKER).unwrap();
    crate::run(Command::new("chmod").arg("+x").arg(stub.join("docker"))).unwrap();
    let setup = |args: &[&str]| {
        let out = Command::new("sh")
            .arg(folder.join("setup.sh"))
            .args(args)
            .env("STUB", &stub)
            .env(
                "PATH",
                format!("{}:{}", stub.display(), std::env::var("PATH").unwrap()),
            )
            .output()
            .unwrap();
        let text = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
        (out.status.code().unwrap(), text)
    };
    let all = |dir: &Path| {
        let out = Command::new("sh")
            .current_dir(dir)
            .args([
                "-c",
                "find . -type f | sort | xargs stat -c '%n %a %y'; find . -type f | sort | xargs sha256sum",
            ])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let hosts = ["--shared", "drive.example.net", "id.example.net"];
    let (code, first) = setup(&hosts);
    assert_eq!(code, 0, "{first}");
    let read = |f: &str| fs::read_to_string(folder.join(f)).unwrap();
    assert_eq!(
        read(".env"),
        "DRIVE_VERSION=none\nID_HOST=id.example.net\nEDGE_SUBNET=172.30.0.0/16\nBACKUP_RECIPIENT=\n"
    );
    let toml = read("service.toml");
    for line in [
        "issuer = \"https://id.example.net\"",
        "audience = \"drive-desktop\"",
        "public_url = \"https://drive.example.net\"",
    ] {
        assert!(toml.contains(line), "{line}: {toml}");
    }
    assert!(read("secrets/database-url").contains("@duh-database/drive"));
    assert_eq!(read("secrets/pocket-id-key").len(), 64);
    let before = all(&folder);

    let (code, second) = setup(&hosts);
    assert_eq!(code, 0, "{second}");
    assert_eq!(all(&folder), before);
    assert!(!second.contains("created"), "{second}");
    // The steps are the same, and in order.
    let steps = |t: &str| t.split_once("What remains").unwrap().1.to_string();
    assert_eq!(steps(&first), steps(&second));
    let calls = fs::read_to_string(stub.join("calls")).unwrap();
    assert_eq!(calls.matches("network create").count(), 1);

    for wrong in [
        &["--shared", "drive.example.net"][..],
        &[
            "--shared",
            "drive.example.net",
            "id.example.net",
            "AGE-SECRET-KEY-1",
        ],
        &["--sign-in", "me"],
        &["--sign-in", "me", "a\"b@example.org"],
        &["a b"],
    ] {
        assert_eq!(setup(wrong).0, 2, "{wrong:?}");
    }
    let (code, text) = setup(&["--sign-in", "me", "me@example.org"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("did not start yet"), "{text}");
    fs::remove_dir_all(dir).unwrap();
}
