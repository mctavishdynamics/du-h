//! Updates a server that runs deploy/shared. The images are built here and
//! sent over ssh, so the server needs no registry and no source.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::run;

/// The images, each with its Containerfile and build context.
const IMAGES: [(&str, &str, &str); 2] = [
    ("drive-service", "deploy/Containerfile", "."),
    (
        "drive-backup",
        "deploy/backup/Containerfile",
        "deploy/backup",
    ),
];

/// The files that the repository owns on the server. Its .env, service.toml,
/// Caddyfile and secrets stay as they are.
const FILES: [&str; 2] = ["deploy/shared/compose.yaml", "deploy/restore.sh"];

/// Runs on the server: $1 the folder, $2 the new version. The files wait in
/// the folder .new. Everything it replaces is kept until the end.
const UPDATE: &str = r#"
set -eu
cd "$1"
new="$2"
old="$(sed -n 's/^DRIVE_VERSION=//p' .env)"
[ -n "$old" ] || { echo "no DRIVE_VERSION in $1/.env" >&2; exit 1; }
running() { docker compose config --services | grep -v '^backup$'; }
start() { docker compose up -d --quiet-pull --remove-orphans && docker compose up -d --wait --wait-timeout 150 $(running); }
version() { sed "s/^DRIVE_VERSION=.*/DRIVE_VERSION=$1/" .env >.env.part && chmod --reference=.env .env.part && mv .env.part .env; }
rm -rf .old && mkdir .old
for f in compose.yaml restore.sh; do if [ -e "$f" ]; then cp -p "$f" .old/; fi; done
back() {
  echo "the new version is not healthy; its last lines:" >&2
  docker compose logs --no-log-prefix --tail 20 duh-service >&2 || true
  if [ -z "$(ls -A .old)" ]; then
    echo "the update failed; this folder had no files of $old to go back to, so $new stays in place" >&2
    exit 1
  fi
  echo "going back to $old" >&2
  cp -p .old/* . && version "$old" && start && echo "$old runs again" >&2
  exit 1
}
mv .new/* . && rmdir .new
version "$new"
start || back
rm -rf .old
# The version before stays for a return by hand; older ones go.
for image in drive-service drive-backup; do
  docker images --format '{{.Tag}}' "$image" | grep -xE '[0-9a-f]{7,40}' | grep -vxF -e "$new" -e "$old" | while read -r t; do
    docker rmi "$image:$t" >/dev/null || true
  done
done
docker compose ps --format 'table {{.Service}}\t{{.Status}}'
"#;

pub fn deploy(root: &Path, to: &str) -> Result<(), String> {
    let (server, folder) = to
        .split_once(':')
        .filter(|(s, f)| !s.is_empty() && !s.starts_with('-') && !f.is_empty())
        .ok_or("name the server and its folder, such as me@example.org:drive")?;
    if !output(git(root, &["status", "--porcelain"]))?.is_empty() {
        return Err("commit first: the version of a server is a commit".into());
    }
    let version = output(git(root, &["rev-parse", "--short=12", "HEAD"]))?;

    // Before a long build, that the server is there and is set up.
    let check = format!(
        "cd {} && test -f .env && test -f service.toml && docker compose version >/dev/null",
        quote(folder)
    );
    run(&mut ssh(server, &check))
        .map_err(|e| format!("{to} is no folder of deploy/shared: {e}"))?;

    for (image, file, context) in IMAGES {
        let tag = format!("{image}:{version}");
        println!("Building {tag}");
        run(Command::new("docker")
            .current_dir(root)
            .args(["build", "--quiet", "--network", "host", "-f", file, "-t"])
            .args([&tag, context]))?;
        let id = output(Command::new("docker").args(["image", "inspect", "-f", "{{.Id}}", &tag]))?;
        let there = ssh(
            server,
            &format!("docker image inspect -f '{{{{.Id}}}}' {tag} 2>/dev/null || true"),
        )
        .output()
        .map_err(|e| format!("ssh: {e}"))?;
        if String::from_utf8_lossy(&there.stdout).trim() == id {
            continue;
        }
        println!("Sending {tag}");
        let send = format!(
            "set -o pipefail; docker save {tag} | gzip -1 | ssh -o BatchMode=yes -- {} 'gunzip | docker load -q'",
            quote(server)
        );
        run(Command::new("bash").args(["-c", &send]))?;
    }

    println!("Updating {to}");
    let new = format!("{}/.new", folder.trim_end_matches('/'));
    run(&mut ssh(
        server,
        &format!("rm -rf {0} && mkdir {0}", quote(&new)),
    ))?;
    run(Command::new("scp")
        .current_dir(root)
        .args(["-q", "-p", "-o", "BatchMode=yes", "--"])
        .args(FILES)
        .arg(format!("{server}:{new}/")))?;
    let mut update = ssh(server, &format!("sh -s -- {} {version}", quote(folder)))
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ssh: {e}"))?;
    update
        .stdin
        .take()
        .expect("a pipe")
        .write_all(UPDATE.as_bytes())
        .map_err(|e| format!("ssh: {e}"))?;
    if !update.wait().map_err(|e| format!("ssh: {e}"))?.success() {
        return Err("the update failed; see above for what the server runs now".into());
    }
    println!("\n{version} runs on {server}.");
    Ok(())
}

fn git(root: &Path, args: &[&str]) -> Command {
    let mut c = Command::new("git");
    c.current_dir(root).args(args);
    c
}

fn ssh(server: &str, command: &str) -> Command {
    let mut c = Command::new("ssh");
    c.args(["-o", "BatchMode=yes", "--", server, command]);
    c
}

/// Text as one word of a shell.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn output(mut command: impl std::borrow::BorrowMut<Command>) -> Result<String, String> {
    let command = command.borrow_mut();
    let name = command.get_program().to_string_lossy().into_owned();
    let out = command
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("{name}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{name} failed ({})", out.status));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    /// Runs the update in a folder with a docker that never becomes healthy,
    /// and returns what it said and the folder's version after it.
    fn failed_update(name: &str, files_before: &[&str]) -> (String, String) {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("drive-deploy-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".new")).unwrap();
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::write(dir.join(".env"), "DRIVE_VERSION=aaaaaaa\n").unwrap();
        for f in files_before {
            fs::write(dir.join(f), "old").unwrap();
        }
        for f in ["compose.yaml", "restore.sh"] {
            fs::write(dir.join(".new").join(f), "new").unwrap();
        }
        let docker = dir.join("bin/docker");
        fs::write(
            &docker,
            "#!/bin/sh\ncase \"$*\" in\n*--services) echo duh-service;;\n\
             *--wait*) grep -q aaaaaaa .env;;\nesac\n",
        )
        .unwrap();
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!(
            "{}:{}",
            dir.join("bin").display(),
            std::env::var("PATH").unwrap()
        );
        let out = std::process::Command::new("sh")
            .args(["-c", super::UPDATE, "sh"])
            .arg(&dir)
            .arg("bbbbbbb")
            .env("PATH", path)
            .output()
            .unwrap();
        assert!(!out.status.success());
        let env = fs::read_to_string(dir.join(".env")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        (String::from_utf8_lossy(&out.stderr).into_owned(), env)
    }

    #[test]
    fn a_failed_update_promises_a_return_only_when_there_is_one() {
        let (said, env) = failed_update("first", &[]);
        assert!(!said.contains("going back"), "{said}");
        assert!(said.contains("no files of aaaaaaa to go back to"), "{said}");
        assert_eq!(env, "DRIVE_VERSION=bbbbbbb\n");

        let (said, env) = failed_update("later", &["compose.yaml"]);
        assert!(said.contains("going back to aaaaaaa"), "{said}");
        assert!(said.contains("aaaaaaa runs again"), "{said}");
        assert_eq!(env, "DRIVE_VERSION=aaaaaaa\n");
    }

    #[test]
    fn a_name_stays_one_word() {
        assert_eq!(super::quote("a b"), "'a b'");
        assert_eq!(super::quote("it's $HOME"), r"'it'\''s $HOME'");
    }
}
