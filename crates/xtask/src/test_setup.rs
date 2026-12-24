//! Prepares a computer for the tests: a database server in a container, an
//! S3 server, the window, and the file that names them. Nothing is installed
//! outside of the repository.

use std::fs;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::deploy::output;
use crate::run;

/// What must be installed: its name, and its packages on Arch, on Debian and
/// Ubuntu, and on Fedora.
pub type Need = (&'static str, [&'static str; 3]);

/// The programs that tests start.
const PROGRAMS: [Need; 12] = [
    ("Xvfb", ["xorg-server-xvfb", "xvfb", "xorg-x11-server-Xvfb"]),
    ("bwrap", ["bubblewrap"; 3]),
    ("dbus-daemon", ["dbus", "dbus", "dbus-daemon"]),
    ("ffmpeg", ["ffmpeg", "ffmpeg", "ffmpeg-free"]),
    ("firefox", ["firefox", "firefox-esr", "firefox"]),
    ("gnome-keyring-daemon", ["gnome-keyring"; 3]),
    ("go", ["go", "golang-go", "golang"]),
    ("node", ["nodejs"; 3]),
    ("npm", ["npm", "npm", "nodejs-npm"]),
    ("pdftoppm", ["poppler", "poppler-utils", "poppler-utils"]),
    ("python3", ["python", "python3", "python3"]),
    ("xdotool", ["xdotool"; 3]),
];

/// The command that installs what is missing here.
pub fn install_with(needs: &[Need]) -> String {
    let system = fs::read_to_string("/etc/os-release").unwrap_or_default();
    install_on(&system, needs)
}

fn install_on(system: &str, needs: &[Need]) -> String {
    let like: Vec<&str> = system
        .lines()
        .filter_map(|l| l.strip_prefix("ID=").or(l.strip_prefix("ID_LIKE=")))
        .flat_map(|v| v.trim_matches('"').split(' '))
        .collect();
    let known = [
        ("arch", "sudo pacman -S --needed"),
        ("debian", "sudo apt install"),
        ("fedora", "sudo dnf install"),
    ];
    let packages = |at: usize| {
        let mut p: Vec<&str> = needs.iter().map(|n| n.1[at]).collect();
        p.dedup();
        p.join(" ")
    };
    match known.iter().position(|(id, _)| like.contains(id)) {
        Some(at) => format!("Install them with: {} {}", known[at].1, packages(at)),
        None => format!(
            "Install the packages of your system for them. On Arch they are: {}",
            packages(0)
        ),
    }
}

const DATABASE: &str = "drive-test-database";
const S3FS: &str = "s3s-fs@0.17.0";

pub fn setup(root: &Path) -> Result<(), String> {
    let missing: Vec<Need> = PROGRAMS
        .into_iter()
        .filter(|(p, _)| find(p).is_none())
        .collect();
    fs::create_dir_all(root.join("target")).map_err(|e| format!("target: {e}"))?;
    crate::check_libraries(&root.join("target"))?;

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
    let port = database(root)?;

    let file = root.join("target/test-env.sh");
    fs::write(&file, env(&port)).map_err(|e| format!("{}: {e}", file.display()))?;
    println!(
        "\nReady. In the root of the repository:\n\n  . target/test-env.sh\n  scripts/test-parallel.sh\n\n\
         `docker rm -f {DATABASE}` removes the database server again."
    );
    if missing.is_empty() {
        return Ok(());
    }
    let programs: Vec<&str> = missing.iter().map(|(p, _)| *p).collect();
    Err(format!(
        "the tests that need these will fail, since they are not installed: {}\n{}\n\
         Then run this again.",
        programs.join(", "),
        install_with(&missing)
    ))
}

/// Starts the server unless it runs, and returns its port on this computer.
/// It keeps its data in memory: a test needs none of it afterwards.
fn database(root: &Path) -> Result<String, String> {
    let port = || output(Command::new("docker").args(["port", DATABASE, "5432/tcp"]));
    let known = Command::new("docker")
        .args(["start", DATABASE])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("docker: {e}"))?;
    if !known.success() {
        // The same image as on a server, and a port that stays after a restart
        // of the computer.
        let compose = "deploy/compose.yaml";
        let text = fs::read_to_string(root.join(compose)).map_err(|e| format!("{compose}: {e}"))?;
        let image = crate::images::bases(&text)
            .find(|i| i.contains("/postgres:"))
            .ok_or("deploy/compose.yaml names no PostgreSQL")?;
        let free = TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map_err(|e| format!("no free port: {e}"))?;
        run(Command::new("docker")
            .args(["run", "-d", "--name", DATABASE])
            .args(["--label", "drive.test=1", "--restart", "unless-stopped"])
            .args([
                "-p",
                &format!("{free}:5432"),
                "-e",
                "POSTGRES_PASSWORD=test",
            ])
            .args(["--tmpfs", "/var/lib/postgresql/data"])
            .arg(image)
            .args(["-c", "max_connections=300", "-c", "fsync=off"])
            .stdout(Stdio::null()))?;
    }
    // Over the network: the first start listens on its socket only.
    let ready = |_: &u32| {
        Command::new("docker")
            .args(["exec", DATABASE, "pg_isready", "-q", "-h", "127.0.0.1"])
            .status()
            .is_ok_and(|s| s.success())
    };
    let wait = |_: &u32| std::thread::sleep(Duration::from_millis(500));
    if !(0..120).inspect(wait).any(|n| ready(&n)) {
        return Err(format!(
            "the database does not start; see `docker logs {DATABASE}`"
        ));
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

#[test]
fn a_missing_program_comes_with_the_command_of_the_system() {
    let needs = [PROGRAMS[0], PROGRAMS[4]];
    for (system, command) in [
        (
            "NAME=x\nID=arch\n",
            "sudo pacman -S --needed xorg-server-xvfb firefox",
        ),
        (
            "ID=ubuntu\nID_LIKE=debian\n",
            "sudo apt install xvfb firefox-esr",
        ),
        (
            "ID=fedora\n",
            "sudo dnf install xorg-x11-server-Xvfb firefox",
        ),
        ("ID=other\n", "On Arch they are: xorg-server-xvfb firefox"),
    ] {
        let said = install_on(system, &needs);
        assert!(said.ends_with(command), "{said}");
    }
}
