//! Prepares a computer for the tests: a database server in a container, an
//! S3 server, the window, and the file that names them. Nothing is installed
//! outside of the repository.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::deploy::output;
use crate::run;

/// The programs that tests start, with their Arch packages.
const PROGRAMS: [(&str, &str); 10] = [
    ("Xvfb", "xorg-server-xvfb"),
    ("bwrap", "bubblewrap"),
    ("dbus-daemon", "dbus"),
    ("ffmpeg", "ffmpeg"),
    ("firefox", "firefox"),
    ("gnome-keyring-daemon", "gnome-keyring"),
    ("go", "go"),
    ("node", "nodejs"),
    ("npm", "npm"),
    ("xdotool", "xdotool"),
];

const DATABASE: &str = "drive-test-database";
const S3FS: &str = "s3s-fs@0.17.0";

pub fn setup(root: &Path) -> Result<(), String> {
    let missing: Vec<_> = PROGRAMS.iter().filter(|(p, _)| find(p).is_none()).collect();

    println!("The S3 server of the tests, {S3FS}");
    run(Command::new("cargo")
        .current_dir(root)
        .args(["install", "--locked", "--quiet", "--features", "binary"])
        .args(["--root", "target/test-tools", S3FS]))?;
    if find("npm").is_some() {
        println!("The packages of the web app");
        run(Command::new("npm").current_dir(root.join("web/app")).args([
            "ci",
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
            "--silent",
        ]))?;
    }
    println!("The desktop window");
    run(Command::new("cargo")
        .current_dir(root.join("desktop"))
        .args(["build", "--quiet", "--locked", "--target-dir", "target"]))?;
    println!("The database server, in the container {DATABASE}");
    let port = database()?;

    let file = root.join("target/test-env.sh");
    fs::write(&file, env(&port)).map_err(|e| format!("{}: {e}", file.display()))?;
    println!(
        "\nReady. In the root of the repository:\n\n  . target/test-env.sh\n  scripts/test-parallel.sh\n\n\
         `docker rm -f {DATABASE}` removes the database server again."
    );
    if missing.is_empty() {
        return Ok(());
    }
    let (programs, packages): (Vec<_>, Vec<_>) = missing.into_iter().copied().unzip();
    Err(format!(
        "the tests that need these will fail, since they are not installed: {}\n\
         On Arch: sudo pacman -S --needed {}\nThen run this again.",
        programs.join(", "),
        packages.join(" ")
    ))
}

/// Starts the server unless it runs, and returns its port on this computer.
/// It keeps its data in memory: a test needs none of it afterwards.
fn database() -> Result<String, String> {
    let port = || output(Command::new("docker").args(["port", DATABASE, "5432/tcp"]));
    let known = Command::new("docker")
        .args(["start", DATABASE])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("docker: {e}"))?;
    if !known.success() {
        run(Command::new("docker")
            .args(["run", "-d", "--name", DATABASE])
            .args(["--label", "drive.test=1", "--restart", "unless-stopped"])
            .args(["-p", "127.0.0.1::5432", "-e", "POSTGRES_PASSWORD=test"])
            .args(["--tmpfs", "/var/lib/postgresql/data"])
            .args(["docker.io/library/postgres:17"])
            .args(["-c", "max_connections=300", "-c", "fsync=off"])
            .stdout(Stdio::null()))?;
    }
    let address = port()?;
    let port = address
        .lines()
        .next()
        .and_then(|a| a.rsplit_once(':'))
        .ok_or("docker names no port of the database")?;
    Ok(port.1.to_string())
}

/// The file has no path of this computer: it is read in the root.
fn env(port: &str) -> String {
    let mut text = format!(
        "# Made by `cargo xtask test-setup`. Read it in the root of the repository.\n\
         export DRIVE_TEST_DATABASE_URL=postgres://postgres:test@127.0.0.1:{port}/postgres\n\
         export DRIVE_TEST_S3FS=\"$PWD/target/test-tools/bin/s3s-fs\"\n\
         export DRIVE_TEST_DESKTOP=\"$PWD/desktop/target/debug/drive-desktop\"\n"
    );
    for (variable, program) in [
        ("DRIVE_TEST_XDOTOOL", "xdotool"),
        ("DRIVE_TEST_KEYRING", "gnome-keyring-daemon"),
    ] {
        if find(program).is_some() {
            text += &format!("export {variable}={program}\n");
        }
    }
    if cfg!(all(target_arch = "x86_64", target_env = "gnu")) {
        text +=
            "export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=\"$PWD/scripts/tools/hostcc\"\n";
    }
    text
}

fn find(program: &str) -> Option<()> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .any(|p| p.join(program).is_file())
        .then_some(())
}
