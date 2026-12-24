//! Updates a server that runs deploy/shared. The images are built here and
//! sent over ssh, so the server needs no registry and no source.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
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

/// Runs on the server.
const UPDATE: &str = include_str!("update.sh");

/// Starts it there, with it on standard input: $1 the folder, then what the
/// script takes. The update is a process apart that holds the lock and writes
/// to a file, so the connection only follows it. When the connection ends,
/// the update goes on to its end or its way back.
const LAUNCH: &str = r#"
cd "$1" || exit 1
shift
exec 9>.update.lock
if ! flock -n 9; then
  rm -rf "$4"
  echo "another update is running; follow it with: tail -f $PWD/.update.log" >&2
  exit 5
fi
cat >.update.sh
: >.update.log
setsid sh .update.sh "$@" >>.update.log 2>&1 </dev/null &
tail -n +1 -f --pid=$! .update.log 9>&-
wait $!
"#;

/// The builder of the drive's images. Its cache is apart, so that a limit on
/// it takes nothing from other projects.
const BUILDER: &str = "drive";

#[derive(Default)]
pub struct Options {
    /// Bring the images and files to a new server and start nothing.
    pub prepare: bool,
    /// Update also when the old version cannot use the database afterwards.
    pub no_way_back: bool,
}

pub fn deploy(root: &Path, to: &str, options: &Options) -> Result<(), String> {
    let (server, folder) = to
        .split_once(':')
        .filter(|(s, f)| !s.is_empty() && !s.starts_with('-') && !f.is_empty())
        .ok_or("name the server and its folder, such as me@example.org:drive")?;
    let version = output(git(root, &["rev-parse", "--short=12", "HEAD"]))?;
    let source = Source::of_commit(root, &version)?;
    if !output(git(
        root,
        &["status", "--porcelain", "--untracked-files=no"],
    ))?
    .is_empty()
    {
        println!("Note: this sends the commit {version}. Changes that are not committed stay out.");
    }

    // Before a long build, that the server is there and is set up.
    let check = format!(
        "cd {} && test -f .env && test -f service.toml && docker compose version >/dev/null",
        quote(folder)
    );
    run(&mut ssh(server, &check)).map_err(|e| {
        format!("{to} is not a folder with .env and service.toml, as deploy/shared/README.md describes, or has no Docker: {e}")
    })?;

    builder()?;
    for (image, file, context) in IMAGES {
        let tag = format!("{image}:{version}");
        println!("Building {tag}");
        run(Command::new("docker")
            .current_dir(&source.folder)
            .args(["buildx", "build", "--builder", BUILDER, "--load"])
            .args(["--quiet", "-f", file, "-t", &tag, context]))?;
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

    println!(
        "{} {to}",
        if options.prepare {
            "Preparing"
        } else {
            "Updating"
        }
    );
    // A name of its own, since another update may run.
    let files = format!(".new-{version}-{}", std::process::id());
    let new = format!("{}/{files}", folder.trim_end_matches('/'));
    run(&mut ssh(server, &format!("mkdir {}", quote(&new))))?;
    run(Command::new("scp")
        .current_dir(&source.folder)
        .args(["-q", "-p", "-o", "BatchMode=yes", "--"])
        .args(FILES)
        .arg(format!("{server}:{new}/")))?;
    let mode = if options.prepare { "prepare" } else { "update" };
    let way = if options.no_way_back {
        "no-way-back"
    } else {
        "way-back"
    };
    let mut update = ssh(
        server,
        &format!(
            "sh -c {} sh {} {version} {mode} {way} {files}",
            quote(LAUNCH),
            quote(folder)
        ),
    )
    .stdin(Stdio::piped())
    .spawn()
    .map_err(|e| format!("ssh: {e}"))?;
    update
        .stdin
        .take()
        .expect("a pipe")
        .write_all(UPDATE.as_bytes())
        .map_err(|e| format!("ssh: {e}"))?;
    let end = update.wait().map_err(|e| format!("ssh: {e}"))?;
    if !end.success() {
        return Err(why(end.code()).into());
    }
    if options.prepare {
        println!(
            "\nThe server has {version}, and nothing was started. Restore the database there\n\
             before you start it: see \"The server is lost\" in deploy/shared/README.md."
        );
        return Ok(());
    }
    clean_up(&version);
    if let Some(note) = crate::images::age_note(root) {
        println!("\n{note}");
    }
    println!("\n{version} runs on {server}.");
    Ok(())
}

/// What the end of the script on the server means.
fn why(code: Option<i32>) -> &'static str {
    match code {
        Some(1) => "there was no update; the version before runs, and the reason is above",
        Some(3) => "THE DRIVE IS DOWN; what to try next is above",
        Some(4) => "the drive did not start on this new server; the reason is above",
        Some(5) => "nothing was done",
        // ssh itself, or a signal.
        _ => "the connection ended before the update did; it goes on alone. Read its end in .update.log in the folder on the server",
    }
}

/// The files of a commit in a folder of their own. What is changed, ignored
/// or not committed in the repository cannot reach an image.
struct Source {
    folder: PathBuf,
}

impl Source {
    fn of_commit(root: &Path, version: &str) -> Result<Self, String> {
        let folder =
            std::env::temp_dir().join(format!("drive-deploy-{version}-{}", std::process::id()));
        fs::create_dir(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let source = Self { folder };
        let mut archive = git(root, &["archive", version])
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("git: {e}"))?;
        run(Command::new("tar")
            .args(["-x", "-C"])
            .arg(&source.folder)
            .stdin(archive.stdout.take().expect("a pipe")))?;
        if !archive.wait().is_ok_and(|s| s.success()) {
            return Err("git archive failed".into());
        }
        Ok(source)
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// Makes the builder once. It uses the connection of the computer itself, so
/// that it also works where a firewall forwards nothing for containers.
fn builder() -> Result<(), String> {
    let known = Command::new("docker")
        .args(["buildx", "inspect", BUILDER])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("docker: {e}"))?;
    if known.success() {
        return Ok(());
    }
    run(Command::new("docker")
        .args(["buildx", "create", "--name", BUILDER])
        .args(["--driver", "docker-container"])
        .args(["--driver-opt", "network=host"])
        .stdout(Stdio::null()))
}

/// Keeps the images of the two newest versions on this computer and a build
/// cache of bounded size. The update is done, so a failure here is a note.
fn clean_up(version: &str) {
    for (image, _, _) in IMAGES {
        let tags = output(Command::new("docker").args(["images", "--format", "{{.Tag}}", image]))
            .unwrap_or_default();
        for tag in old_tags(&tags, version) {
            let _ = run(Command::new("docker")
                .args(["rmi", &format!("{image}:{tag}")])
                .stdout(Stdio::null()));
        }
    }
    let _ = run(Command::new("docker")
        .args(["buildx", "prune", "--builder", BUILDER, "--force"])
        .args(["--max-used-space", "10gb"])
        .stdout(Stdio::null()));
}

/// Of the tags of an image, newest first, those of commits that may go: all
/// but this version and the newest other one.
fn old_tags<'a>(tags: &'a str, version: &str) -> Vec<&'a str> {
    tags.lines()
        .filter(|t| (7..=40).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_hexdigit()))
        .filter(|t| *t != version)
        .skip(1)
        .collect()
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

pub fn output(mut command: impl std::borrow::BorrowMut<Command>) -> Result<String, String> {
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
    use super::*;

    #[test]
    fn a_name_stays_one_word() {
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's $HOME"), r"'it'\''s $HOME'");
    }

    #[test]
    fn the_two_newest_versions_stay() {
        let tags = "latest\nccccccc\nbbbbbbb\naaaaaaa\ntest\n";
        assert_eq!(old_tags(tags, "ccccccc"), ["aaaaaaa"]);
        // An older commit was deployed again.
        assert_eq!(old_tags(tags, "aaaaaaa"), ["bbbbbbb"]);
        assert!(old_tags("latest\nccccccc\n", "ccccccc").is_empty());
    }

    fn sh(dir: &Path, script: &str) -> String {
        let out = Command::new("sh")
            .current_dir(dir)
            .args(["-ec", script])
            .output()
            .unwrap();
        assert!(out.status.success(), "{script}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("drive-xtask-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_what_is_committed_reaches_the_build() {
        let dir = folder("source");
        sh(
            &dir,
            "git init -q . && mkdir sub && echo committed >sub/file && echo sub/ignored >.gitignore
             git add . && git -c user.name=t -c user.email=t@example.org -c commit.gpgsign=false commit -qm t
             echo changed >sub/file; echo new >sub/untracked; echo x >sub/ignored; echo staged >sub/staged; git add sub/staged",
        );
        let version = output(git(&dir, &["rev-parse", "--short=12", "HEAD"])).unwrap();
        let source = Source::of_commit(&dir, &version).unwrap();
        assert_eq!(
            sh(&source.folder, "cat sub/file; ls sub"),
            "committed\nfile\n"
        );
        let gone = source.folder.clone();
        drop(source);
        assert!(!gone.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    /// A stub of `docker` that writes down its calls. Versions named in the
    /// file `sick` do not become healthy; `schema-<version>` is the answer of
    /// an image.
    const DOCKER: &str = r#"#!/bin/sh
echo "$*" >>"$STUB/calls"
v="$(sed -n 's/^DRIVE_VERSION=//p' .env)"
case "$*" in
  "compose config --services") printf 'duh-service\nduh-database\nbackup\n' ;;
  "compose up"*--wait*) while [ -e "$STUB/slow" ]; do /bin/sleep 0.1; done; ! grep -qx "$v" "$STUB/sick" ;;
  "compose ps -q") cat "$STUB/up" ;;
  "compose ps"*) echo "duh-service of $v" ;;
  "compose logs"*backup) echo "backup lines" ;;
  "compose logs"*) echo "lines of $v" ;;
  "compose exec"*healthz) echo '{"healthy":true,"commit":"'"$(cat "$STUB/says" 2>/dev/null || echo "$v")"'"}' ;;
  "compose exec"*healthy) [ ! -e "$STUB/no-backup" ] ;;
  run*) for i in "$@"; do case "$i" in drive-service:*) cat "$STUB/schema-${i#*:}" || exit 1 ;; esac; done ;;
  images*) printf 'latest\nbbbbbbb\naaaaaaa\n9999999\n' ;;
esac
"#;

    struct Server(PathBuf);

    impl Server {
        /// A folder of deploy/shared with version aaaaaaa.
        fn new(name: &str) -> Self {
            let dir = folder(name);
            fs::create_dir_all(dir.join("stub")).unwrap();
            fs::write(dir.join("stub/docker"), DOCKER).unwrap();
            fs::write(dir.join("stub/sleep"), "#!/bin/sh\n").unwrap();
            sh(
                &dir,
                "chmod +x stub/*; touch stub/sick; echo container >stub/up
                 mkdir drive drive/.new-t; cd drive
                 printf 'ID_HOST=x\nDRIVE_VERSION=aaaaaaa\nEDGE_SUBNET=y\n' >.env; chmod 640 .env
                 for f in compose.yaml restore.sh; do echo old >$f; echo new >.new-t/$f; done",
            );
            Self(dir)
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.0.join(name), text).unwrap();
        }

        /// The exit code and all that the operator reads.
        fn update(&self, args: &[&str]) -> (i32, String) {
            self.end_of(self.launch(args, ".new-t"))
        }

        fn launch(&self, args: &[&str], files: &str) -> std::process::Child {
            let stub = self.0.join("stub");
            let path = format!("{}:{}", stub.display(), std::env::var("PATH").unwrap());
            let mut child = Command::new("sh")
                .args(["-c", LAUNCH, "sh"])
                .arg(self.0.join("drive"))
                .arg("bbbbbbb")
                .args(args)
                .arg(files)
                .env("PATH", path)
                .env("STUB", &stub)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            // One that is refused reads nothing.
            let _ = child.stdin.take().unwrap().write_all(UPDATE.as_bytes());
            child
        }

        fn end_of(&self, child: std::process::Child) -> (i32, String) {
            let out = child.wait_with_output().unwrap();
            let text = [out.stdout, out.stderr].concat();
            (out.status.code().unwrap(), String::from_utf8(text).unwrap())
        }

        fn calls(&self) -> String {
            fs::read_to_string(self.0.join("stub/calls")).unwrap()
        }

        /// The version and which files are in place.
        fn state(&self) -> String {
            sh(
                &self.0.join("drive"),
                "sed -n 's/^DRIVE_VERSION=//p' .env; cat compose.yaml restore.sh; stat -c %a .env",
            )
            .replace('\n', " ")
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn an_update_that_works() {
        let s = Server::new("good");
        let (code, text) = s.update(&["update", "way-back"]);
        assert_eq!(code, 0, "{text}");
        assert_eq!(s.state(), "bbbbbbb new new 640 ");
        assert!(text.contains("duh-service of bbbbbbb"), "{text}");
        assert!(!text.contains("WARNING"), "{text}");
        assert!(text.contains("itself says that it is bbbbbbb"), "{text}");
        assert!(s.calls().contains("rmi drive-service:9999999"));
        assert!(!s.calls().contains("rmi drive-service:aaaaaaa"));
    }

    #[test]
    fn two_updates_at_once_are_one() {
        let s = Server::new("twice");
        s.write("stub/slow", "");
        let first = s.launch(&["update", "way-back"], ".new-t");
        while !s.0.join("stub/calls").exists() || !s.calls().contains("--wait") {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let before = s.calls();
        sh(
            &s.0,
            "mkdir drive/.new-u; echo other >drive/.new-u/compose.yaml",
        );
        let (code, text) = s.end_of(s.launch(&["update", "way-back"], ".new-u"));
        assert_eq!(code, 5, "{text}");
        assert!(text.contains("another update is running"), "{text}");
        assert_eq!(s.calls(), before, "the second one did something");
        assert!(!s.0.join("drive/.new-u").exists());
        fs::remove_file(s.0.join("stub/slow")).unwrap();
        let (code, text) = s.end_of(first);
        assert_eq!(code, 0, "{text}");
        assert_eq!(s.state(), "bbbbbbb new new 640 ");
    }

    #[test]
    fn an_update_goes_on_without_its_connection() {
        let s = Server::new("lost");
        s.write("stub/slow", "");
        s.write("stub/sick", "bbbbbbb\n");
        let mut first = s.launch(&["update", "way-back"], ".new-t");
        while !s.0.join("stub/calls").exists() || !s.calls().contains("--wait") {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        first.kill().unwrap();
        drop(first.stdout.take());
        first.wait().unwrap();
        assert!(s.state().starts_with("bbbbbbb new"), "{}", s.state());
        fs::remove_file(s.0.join("stub/slow")).unwrap();
        // The lock is free when it came to its end.
        sh(&s.0, "flock -w 20 drive/.update.lock true");
        assert_eq!(s.state(), "aaaaaaa old old 640 ");
        let log = fs::read_to_string(s.0.join("drive/.update.log")).unwrap();
        assert!(log.contains("aaaaaaa runs again"), "{log}");
        assert!(why(None).contains(".update.log"));
    }

    #[test]
    fn a_first_installation_has_no_way_back() {
        let new = |name| {
            let s = Server::new(name);
            sh(&s.0, "cd drive; rm compose.yaml restore.sh; printf 'DRIVE_VERSION=none\nID_HOST=x\n' >.env; chmod 640 .env");
            s
        };
        let s = new("first");
        let (code, text) = s.update(&["update", "way-back"]);
        assert_eq!(code, 0, "{text}");
        assert_eq!(s.state(), "bbbbbbb new new 640 ");
        assert!(text.contains("for the first time"), "{text}");

        let s = new("first-fails");
        s.write("stub/sick", "bbbbbbb\n");
        let (code, text) = s.update(&["update", "way-back"]);
        assert_eq!(code, 4, "{text}");
        assert!(text.contains("DID NOT START"), "{text}");
        assert!(text.contains("lines of bbbbbbb"), "{text}");
        assert!(!text.contains("going back"), "{text}");
        assert!(s.calls().ends_with("compose stop\n"), "{}", s.calls());
        // The next try is a first one again.
        assert!(s.state().starts_with("none new"), "{}", s.state());
    }

    #[test]
    fn an_update_without_a_backup_says_so() {
        let s = Server::new("no-backup");
        s.write("stub/no-backup", "");
        let (code, text) = s.update(&["update", "way-back"]);
        assert_eq!(code, 0, "{text}");
        assert!(text.contains("HAS NO GOOD BACKUP"), "{text}");
        assert!(!text.contains("THE SERVICE SAYS"), "{text}");

        // What runs is not what was sent.
        let s = Server::new("other");
        s.write("stub/says", "aaaaaaa");
        let (code, text) = s.update(&["update", "way-back"]);
        assert_eq!(code, 0, "{text}");
        assert!(
            text.contains("SAYS THAT IT IS aaaaaaa, and not bbbbbbb"),
            "{text}"
        );
        assert!(text.contains("backup lines"), "{text}");
    }

    #[test]
    fn an_update_that_goes_back() {
        let s = Server::new("back");
        s.write("stub/sick", "bbbbbbb\n");
        let (code, text) = s.update(&["update", "way-back"]);
        assert_eq!(code, 1, "{text}");
        assert!(text.contains("aaaaaaa runs again"), "{text}");
        assert!(!text.contains("DOWN"), "{text}");
        assert_eq!(s.state(), "aaaaaaa old old 640 ");
    }

    #[test]
    fn an_update_that_cannot_go_back_says_that_the_drive_is_down() {
        let s = Server::new("down");
        s.write("stub/sick", "bbbbbbb\naaaaaaa\n");
        let (code, text) = s.update(&["update", "way-back"]);
        assert_eq!(code, 3, "{text}");
        let after = text.split_once("going back to aaaaaaa").unwrap().1;
        for part in [
            "THE DRIVE IS DOWN: neither bbbbbbb nor aaaaaaa became healthy",
            "duh-service of aaaaaaa",
            "lines of aaaaaaa",
            "docker compose up -d",
        ] {
            assert!(after.contains(part), "{part}: {text}");
        }
        assert_eq!(s.state(), "aaaaaaa old old 640 ");
        assert!(why(Some(3)).contains("DOWN") && !why(Some(1)).contains("DOWN"));
    }

    #[test]
    fn a_schema_without_a_way_back_needs_a_yes() {
        let s = Server::new("schema");
        // The version of today does not know the question.
        s.write("stub/schema-bbbbbbb", "2 1\n");
        let (code, text) = s.update(&["update", "way-back"]);
        assert_eq!(code, 1, "{text}");
        assert!(text.contains("Nothing was changed"), "{text}");
        assert_eq!(s.state(), "aaaaaaa old old 640 ");
        assert!(!s.calls().contains("up -d"), "{}", s.calls());

        sh(
            &s.0,
            "mkdir drive/.new-t; echo new >drive/.new-t/compose.yaml; echo new >drive/.new-t/restore.sh",
        );
        s.write("stub/sick", "bbbbbbb\n");
        let (code, text) = s.update(&["update", "no-way-back"]);
        assert_eq!(code, 3, "{text}");
        assert!(text.contains("./restore.sh - '20"), "{text}");
        assert!(!text.contains("going back"), "{text}");

        // A later version knows it: added tables do not close the way.
        for (new, open) in [("3 2\n", true), ("4 3\n", false)] {
            let s = Server::new("schema-later");
            s.write("stub/schema-aaaaaaa", "2 1\n");
            s.write("stub/schema-bbbbbbb", new);
            let (code, text) = s.update(&["update", "way-back"]);
            assert_eq!(code == 0, open, "{new}: {text}");
        }
    }

    #[test]
    fn a_new_server_is_prepared_and_not_started() {
        let s = Server::new("prepare");
        s.write("stub/up", "");
        sh(
            &s.0,
            "cd drive; rm compose.yaml restore.sh; printf 'ID_HOST=x\n' >.env; chmod 640 .env",
        );
        let (code, text) = s.update(&["prepare", "way-back"]);
        assert_eq!(code, 0, "{text}");
        assert_eq!(s.state(), "bbbbbbb new new 640 ");
        let calls = fs::read_to_string(s.0.join("stub/calls")).unwrap_or_default();
        assert!(!calls.contains("up") && !calls.contains("start"), "{calls}");

        // Never below a drive that runs.
        let s = Server::new("prepare-running");
        let (code, text) = s.update(&["prepare", "way-back"]);
        assert_eq!(code, 1, "{text}");
        assert_eq!(s.state(), "aaaaaaa old old 640 ");
        assert!(!s.calls().contains("up -d"), "{}", s.calls());
    }
}
