//! Tasks of this repository, run as `cargo xtask <task>`.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;
use std::{env, fs, thread};

mod deploy;
mod images;
#[cfg(test)]
mod setup;
mod test_setup;

const USAGE: &str = "\
Usage: cargo xtask <task>

  install-desktop   Build the drive for this computer and install it for the
                    current user: the command `drive`, its daemon as a systemd
                    user service, the window `drive-desktop` and the recovery
                    readers. Run it again to update.

  install-reader    Install only the recovery readers: `drive-recover`, and
                    `drive-recover-go` when Go is here. docs/RESTORE.md is the
                    guide for them.

  uninstall-desktop Stop the daemon and remove what install-desktop put in
                    place. Keys and state stay, and it says where.

  deploy <server>:<folder>
                    Update a server that runs deploy/shared to the committed
                    version, over ssh. The server pulls the images that GitHub
                    published; without them they are built and tried here and
                    sent. When the new version does not become healthy, the
                    server goes back to the version before.
      --prepare     Only bring the images and files to a new server and start
                    nothing, so that a lost database can be restored first.
      --no-way-back Update also when the version before cannot use the
                    database afterwards.
      --upgrade-database
                    Let the update bring a new major version of PostgreSQL.
                    The old database is kept.
      --build       Build and try the images here, also when they are
                    published.
      --skip-test   Send images from here without `test-deploy` first, in an
                    emergency.

  test-deploy       Build the images of the committed version and try them on
                    this computer: a first installation, the update from the
                    version before, files through the proxy, and the way back
                    from an update that fails. `deploy` does this by itself
                    for images that it builds.
      --from <commit>
                    The version before, such as the one that the server runs.
                    Its images must be on this computer. Without it the newest
                    other version here is taken.

  update-images     Look up the newest images that the containers start from or
                    run, also PostgreSQL, Caddy and Pocket ID, and write them
                    into the Containerfiles and Compose files.

  test-setup        Prepare what the tests need: a database server in Docker,
                    an S3 server, the packages of the web app, the window, and
                    target/test-env.sh, which names them.";

/// The libraries that the window links.
const LIBRARIES: [test_setup::Need; 5] = [
    ("asound", ["alsa-lib", "libasound2-dev", "alsa-lib-devel"]),
    (
        "freetype",
        ["freetype2", "libfreetype-dev", "freetype-devel"],
    ),
    ("xcb", ["libxcb", "libxcb1-dev", "libxcb-devel"]),
    (
        "xkbcommon",
        ["libxkbcommon", "libxkbcommon-dev", "libxkbcommon-devel"],
    ),
    (
        "xkbcommon-x11",
        [
            "libxkbcommon-x11",
            "libxkbcommon-x11-dev",
            "libxkbcommon-x11-devel",
        ],
    ),
];

const SERVICE: &str = "drive-daemon.service";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["install-desktop"] => install_desktop(),
        ["uninstall-desktop"] => uninstall_desktop(),
        ["install-reader"] => home().and_then(|home| {
            let programs = build_readers(root())?;
            install_readers(&programs, &home.join(".local/bin"))
        }),
        ["test-setup"] => test_setup::setup(root()),
        ["test-deploy"] => deploy::test(root(), None),
        ["test-deploy", "--from", from] => deploy::test(root(), Some(from)),
        ["update-images"] => images::update(root()),
        ["deploy", ref rest @ ..] => {
            deploy_options(rest).and_then(|(to, options)| deploy::deploy(root(), to, &options))
        }
        [] | ["help" | "--help" | "-h"] | ["install-desktop", "--help" | "-h"] => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(format!("no such task: {}\n\n{USAGE}", args.join(" "))),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn deploy_options<'a>(args: &[&'a str]) -> Result<(&'a str, deploy::Options), String> {
    let mut options = deploy::Options::default();
    let mut to = None;
    for arg in args {
        match *arg {
            "--prepare" => options.prepare = true,
            "--no-way-back" => options.no_way_back = true,
            "--upgrade-database" => options.upgrade_database = true,
            "--skip-test" => options.skip_test = true,
            "--build" => options.build = true,
            a if !a.starts_with('-') && to.is_none() => to = Some(a),
            _ => return Err(USAGE.into()),
        }
    }
    Ok((to.ok_or(USAGE)?, options))
}

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("this crate is two folders below the root")
}

fn home() -> Result<PathBuf, String> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
        .ok_or_else(|| "HOME is not set".into())
}

/// Builds the recovery readers and returns their programs. The Go reader is
/// the second opinion, so a computer without Go goes without it.
fn build_readers(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut programs = vec![build(root, &["-p", "drive-recover"])?.join("drive-recover")];
    let go = Command::new("go")
        .arg("version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if go.is_ok_and(|s| s.success()) {
        let program = root.join("target/release/drive-recover-go");
        run(Command::new("go")
            .current_dir(root.join("readers/go"))
            .env("CGO_ENABLED", "0")
            .args(["build", "-trimpath", "-o"])
            .arg(&program)
            .arg("./cmd/drive-recover-go"))?;
        programs.push(program);
    } else {
        println!("Note: Go is not here, so drive-recover-go is not installed.");
    }
    Ok(programs)
}

fn install_readers(programs: &[PathBuf], bin: &Path) -> Result<(), String> {
    for program in programs {
        let name = program.file_name().expect("a program has a name");
        install(program, &bin.join(name), 0o755)?;
        println!("Installed {}", bin.join(name).display());
    }
    Ok(())
}

/// Where the parts of the client are for the current user.
struct Places {
    bin: PathBuf,
    drive: PathBuf,
    window: PathBuf,
    readers: [PathBuf; 2],
    unit: PathBuf,
    entry: PathBuf,
    icon: PathBuf,
    /// Keys, journal and settings, which no task here writes or removes.
    state: PathBuf,
}

impl Places {
    fn of_user() -> Result<Self, String> {
        let home = home()?;
        Ok(Self::below(&home, |name| env::var_os(name)))
    }

    fn below(home: &Path, var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Self {
        let xdg = |name: &str, default: &str| {
            var(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(default))
        };
        let bin = home.join(".local/bin");
        let data = xdg("XDG_DATA_HOME", ".local/share");
        Self {
            drive: bin.join("drive"),
            window: bin.join("drive-desktop"),
            readers: ["drive-recover", "drive-recover-go"].map(|r| bin.join(r)),
            unit: xdg("XDG_CONFIG_HOME", ".config")
                .join("systemd/user")
                .join(SERVICE),
            entry: data.join("applications/drive.desktop"),
            icon: data.join("icons/hicolor/scalable/apps/drive.svg"),
            state: xdg("XDG_STATE_HOME", ".local/state").join("drive"),
            bin,
        }
    }

    fn files(&self) -> [&Path; 7] {
        [
            &self.drive,
            &self.window,
            &self.readers[0],
            &self.readers[1],
            &self.unit,
            &self.entry,
            &self.icon,
        ]
    }
}

/// Stops the daemon and removes the installed files. What only this computer
/// has, its keys above all, stays.
fn uninstall_desktop() -> Result<(), String> {
    let at = Places::of_user()?;
    if at.unit.exists() && quiet(&["show-environment"]) {
        systemctl(&["disable", "--now", "--quiet", SERVICE])?;
        println!("  daemon stopped");
    }
    remove(&at)?;
    if quiet(&["show-environment"]) {
        systemctl(&["daemon-reload"])?;
    }
    if at.state.exists() {
        println!(
            "\nThe keys of this computer and its unfinished transfers are still in\n{}.\n\
             Remove that folder only when another device or the recovery kit opens the vault.",
            at.state.display()
        );
    }
    Ok(())
}

fn remove(at: &Places) -> Result<(), String> {
    for file in at.files() {
        match fs::remove_file(file) {
            Ok(()) => println!("  removed {}", file.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", file.display())),
        }
    }
    Ok(())
}

fn place(
    root: &Path,
    at: &Places,
    drive: &Path,
    window: &Path,
    readers: &[PathBuf],
) -> Result<(), String> {
    install(drive, &at.drive, 0o755)?;
    install(window, &at.window, 0o755)?;
    install_readers(readers, &at.bin)?;
    install(&root.join("deploy").join(SERVICE), &at.unit, 0o644)?;
    install_menu_entry(&root.join("deploy/drive.desktop"), &at.entry, &at.window)?;
    install(&root.join("web/app/public/icon.svg"), &at.icon, 0o644)?;
    Ok(())
}

fn install_desktop() -> Result<(), String> {
    let root = root();
    let at = Places::of_user()?;

    check_libraries(&root.join("target"))?;
    // Both are built before anything is installed, so a failed build leaves
    // the installed version whole.
    let desktop = root.join("desktop");
    let drive = build(root, &["-p", "drive-daemon"])?.join("drive");
    let commit = commit_of(root);
    if commit.is_none() {
        println!("Note: Git names no commit here, so Settings will not show the version.");
    }
    run(&mut window_build(&desktop, commit.as_deref()))?;
    let window = desktop.join("target/release/drive-desktop");
    let readers = build_readers(root)?;

    println!("Installing");
    place(root, &at, &drive, &window, &readers)?;

    start_daemon()?;

    println!(
        "\nInstalled. Open Drive from the menu of your desktop, or run `drive-desktop`.\n\
         A window that was open keeps the old version until you open it again."
    );
    if !env::var_os("PATH").is_some_and(|p| env::split_paths(&p).any(|p| p == at.bin)) {
        println!(
            "Note: {} is not in your PATH. Add it to use the commands in a terminal.",
            at.bin.display()
        );
    }
    Ok(())
}

/// Finds a missing library now rather than at the end of a long build.
fn check_libraries(target: &Path) -> Result<(), String> {
    let probe = target.join("xtask-probe.so");
    let mut missing = Vec::new();
    for need in LIBRARIES {
        let found = Command::new("cc")
            .args(["-shared", "-o"])
            .arg(&probe)
            .arg(format!("-l{}", need.0))
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("cc, the C compiler that Rust links with: {e}"))?;
        if !found.success() {
            missing.push(need);
        }
    }
    let _ = fs::remove_file(&probe);
    if missing.is_empty() {
        return Ok(());
    }
    let libraries: Vec<&str> = missing.iter().map(|(l, _)| *l).collect();
    Err(format!(
        "the window needs libraries that are not installed: {}\n{}",
        libraries.join(", "),
        test_setup::install_with(&missing)
    ))
}

/// Builds the workspace in `dir` and returns the folder of its programs.
fn build(dir: &Path, args: &[&str]) -> Result<PathBuf, String> {
    run(&mut cargo_build(dir, args))?;
    Ok(dir.join("target/release"))
}

fn cargo_build(dir: &Path, args: &[&str]) -> Command {
    println!("Building in {}", dir.display());
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    // An explicit folder, so that a CARGO_TARGET_DIR of the user does not
    // move the result.
    let mut command = Command::new(cargo);
    command
        .current_dir(dir)
        .args(["build", "--release", "--locked", "--target-dir"])
        .arg(dir.join("target"))
        .args(args);
    command
}

/// The build of the window, which shows this commit in Settings.
fn window_build(desktop: &Path, commit: Option<&str>) -> Command {
    let mut command = cargo_build(desktop, &[]);
    match commit {
        Some(c) => command.env("DRIVE_COMMIT", c),
        // One that the shell happens to name is not that of this tree.
        None => command.env_remove("DRIVE_COMMIT"),
    };
    command
}

/// The commit of a tree, with `+changes` after it when what the programs are
/// built from is not as committed. None outside a repository.
fn commit_of(root: &Path) -> Option<String> {
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(root)
            .args(args)
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status.success().then_some(out.stdout)
    };
    let commit = String::from_utf8(git(&["rev-parse", "HEAD"])?).ok()?;
    let sources = ["crates", "desktop", "Cargo.toml", "Cargo.lock"];
    let changes = git(&[&["status", "--porcelain", "--"], &sources[..]].concat())?;
    let mark = if changes.is_empty() { "" } else { "+changes" };
    Some(format!("{}{mark}", commit.trim()))
}

/// Puts a copy in place.
fn install(from: &Path, to: &Path, mode: u32) -> Result<(), String> {
    let content = fs::read(from).map_err(|e| format!("{}: {e}", from.display()))?;
    write(&content, to, mode)
}

/// The menu entry names the program by its full path, because the folder is
/// not in the PATH of every desktop session.
fn install_menu_entry(from: &Path, to: &Path, program: &Path) -> Result<(), String> {
    let entry = fs::read_to_string(from).map_err(|e| format!("{}: {e}", from.display()))?;
    let entry = entry.replace(
        "Exec=drive-desktop\n",
        &format!("Exec=\"{}\"\n", program.display()),
    );
    write(entry.as_bytes(), to, 0o644)
}

/// Writes a file in one step: a running program keeps its old file.
fn write(content: &[u8], to: &Path, mode: u32) -> Result<(), String> {
    let context = |e: std::io::Error| format!("{}: {e}", to.display());
    let folder = to.parent().expect("a path in a folder");
    let name = to.file_name().expect("a file").to_string_lossy();
    let part = folder.join(format!(".{name}.new"));
    fs::create_dir_all(folder).map_err(context)?;
    fs::write(&part, content).map_err(context)?;
    fs::set_permissions(&part, fs::Permissions::from_mode(mode)).map_err(context)?;
    fs::rename(&part, to).map_err(context)?;
    println!("  {}", to.display());
    Ok(())
}

/// Enables the daemon and starts the installed version of it.
fn start_daemon() -> Result<(), String> {
    if !quiet(&["show-environment"]) {
        println!(
            "Note: systemd does not run for this user, so the daemon was not started.\n\
             Start it yourself with `drive daemon`."
        );
        return Ok(());
    }
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", "--quiet", SERVICE])?;
    let was_active = quiet(&["is-active", "--quiet", SERVICE]);
    if !was_active && other_daemon() {
        println!(
            "Note: a `drive daemon` that you started yourself is still running, with the old\n\
             version. Stop it, then run `systemctl --user start drive-daemon`."
        );
        return Ok(());
    }
    systemctl(&["restart", SERVICE])?;
    // It ends at once when it cannot start.
    thread::sleep(Duration::from_secs(1));
    if !quiet(&["is-active", "--quiet", SERVICE]) {
        return Err(
            "the daemon was installed but does not run; see `journalctl --user -u drive-daemon`"
                .into(),
        );
    }
    println!(
        "  daemon {}",
        if was_active { "restarted" } else { "started" }
    );
    Ok(())
}

/// Whether a daemon answers on the socket, for example one started by hand.
fn other_daemon() -> bool {
    env::var_os("XDG_RUNTIME_DIR")
        .is_some_and(|d| UnixStream::connect(Path::new(&d).join("drive/daemon.sock")).is_ok())
}

fn systemctl(args: &[&str]) -> Result<(), String> {
    run(Command::new("systemctl").arg("--user").args(args))
}

/// Whether `systemctl --user` with these arguments succeeds.
fn quiet(args: &[&str]) -> bool {
    Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn run(command: &mut Command) -> Result<(), String> {
    let name = command.get_program().to_string_lossy().into_owned();
    match command.status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("{name} failed ({s})")),
        Err(e) => Err(format!("{name}: {e}")),
    }
}

#[cfg(test)]
mod desktop_tests {
    use super::*;

    #[test]
    fn the_window_is_built_with_the_commit_of_the_tree() {
        let top = env::temp_dir().join(format!("drive-commit-{}", std::process::id()));
        fs::create_dir_all(top.join("desktop")).unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(&top)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.org"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        git(&["init", "-q"]);
        assert_eq!(commit_of(&top), None, "no commit yet");
        fs::write(top.join("desktop/a.rs"), "1").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "t"]);
        let head = git(&["rev-parse", "HEAD"]);
        // A note beside the sources changes no program.
        fs::write(top.join("note.txt"), "x").unwrap();
        assert_eq!(commit_of(&top).as_deref(), Some(&*head));
        let marked = format!("{head}+changes");
        fs::write(top.join("desktop/b.rs"), "new").unwrap();
        assert_eq!(commit_of(&top).as_deref(), Some(&*marked));
        fs::remove_file(top.join("desktop/b.rs")).unwrap();
        fs::write(top.join("desktop/a.rs"), "2").unwrap();
        assert_eq!(commit_of(&top).as_deref(), Some(&*marked));

        let told = |commit: Option<&str>| {
            let c = window_build(&top.join("desktop"), commit);
            let found = c.get_envs().find(|e| e.0 == "DRIVE_COMMIT").unwrap().1;
            found.map(|v| v.to_str().unwrap().to_string())
        };
        assert_eq!(told(Some(&marked)), Some(marked.clone()));
        assert_eq!(told(None), None);
        fs::remove_dir_all(top).unwrap();
    }

    #[test]
    fn what_is_installed_is_removed_and_the_state_stays() {
        let top = env::temp_dir().join(format!("drive-install-{}", std::process::id()));
        let home = top.join("home");
        let at = Places::below(&home, |_| None);
        fs::create_dir_all(&at.state).unwrap();
        fs::write(at.state.join("keystore"), "x").unwrap();
        let program = top.join("program");
        fs::write(&program, "x").unwrap();
        let readers = ["drive-recover", "drive-recover-go"].map(|r| top.join(r));
        for r in &readers {
            fs::write(r, "x").unwrap();
        }
        place(root(), &at, &program, &program, &readers).unwrap();
        assert!(at.files().iter().all(|f| f.is_file()));
        let files = || {
            let mut todo = vec![home.clone()];
            let mut found = Vec::new();
            while let Some(d) = todo.pop() {
                for e in fs::read_dir(d).unwrap() {
                    let p = e.unwrap().path();
                    if p.is_dir() {
                        todo.push(p);
                    } else {
                        found.push(p);
                    }
                }
            }
            found
        };
        assert_eq!(files().len(), 8);
        remove(&at).unwrap();
        assert_eq!(files(), [at.state.join("keystore")]);
        fs::remove_dir_all(top).unwrap();
    }
}
