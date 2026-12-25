//! The images of others, which the drive's own start from or run beside. Each
//! file names them by their content, so that a build is repeatable, every
//! server runs the same, and an update is a commit.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use crate::deploy::output;

pub const FILES: [&str; 6] = [
    "deploy/Containerfile",
    "deploy/backup/Containerfile",
    "deploy/compose.yaml",
    "deploy/shared/compose.yaml",
    "deploy/try/compose.yaml",
    "deploy/worker/Containerfile",
];

/// The words before the date in each file.
const DATE: &str = "# Images as of ";

/// After this many days without an update, a deploy says so.
const OLD_DAYS: u64 = 30;

/// Looks up what each name means today and writes it into the files. Each
/// name is asked for once, since registries count questions, and no file
/// changes before all are answered.
pub fn update(root: &Path) -> Result<(), String> {
    let today = output(Command::new("date").args(["-u", "+%F"]))?;
    let known = RefCell::new(HashMap::<String, String>::new());
    let look_up = |name: &str| {
        if let Some(digest) = known.borrow().get(name) {
            return Ok(digest.clone());
        }
        let digest = output(Command::new("docker").args([
            "buildx",
            "imagetools",
            "inspect",
            "--format",
            "{{.Manifest.Digest}}",
            name,
        ]))?;
        known.borrow_mut().insert(name.into(), digest.clone());
        Ok(digest)
    };
    let mut files = Vec::new();
    for file in FILES {
        let path = root.join(file);
        let text = fs::read_to_string(&path).map_err(|e| format!("{file}: {e}"))?;
        let new = rewrite(&text, &today, look_up)?;
        files.push((file, path, text, new));
    }
    for (file, path, text, new) in files {
        fs::write(&path, &new).map_err(|e| format!("{file}: {e}"))?;
        for (old, new) in bases(&text).zip(bases(&new)) {
            let state = if old == new { "as before" } else { "NEW" };
            println!("{state:9}  {file}: {new}");
        }
    }
    println!(
        "\nTry the images with `cargo xtask test-deploy`, deploy/backup/test.sh and\n\
         deploy/shared/test.sh, and commit. The next deploy brings them to the server.\n\
         A new major version has a name of its own: Pocket ID, Dex and Caddy are changed by\n\
         hand in the files, PostgreSQL as deploy/README.md says."
    );
    Ok(())
}

/// A note when the images were not updated for long.
pub fn age_note(root: &Path) -> Option<String> {
    let seconds = |args: &[&str]| -> Option<u64> {
        let text = output(Command::new("date").args(args)).ok()?;
        text.parse().ok()
    };
    let now = seconds(&["+%s"])?;
    let days = FILES
        .iter()
        .filter_map(|file| {
            let text = fs::read_to_string(root.join(file)).ok()?;
            let line = text.lines().find_map(|l| l.strip_prefix(DATE))?;
            let then = seconds(&["-u", "+%s", "-d", line.get(..10)?])?;
            Some(now.saturating_sub(then) / 86400)
        })
        .max()?;
    (days > OLD_DAYS).then(|| {
        format!(
            "Note: the images of the containers are {days} days old and miss security updates since then.\n\
             Run `cargo xtask update-images`, commit, and deploy again."
        )
    })
}

/// Where the images of the drive itself are published.
const OWN: &str = "ghcr.io/mctavishdynamics/drive-";

/// The images of others that a Containerfile starts from or a Compose file
/// runs. Stages of the same file have no registry in their name, and the
/// images of the drive itself are named by their commit.
pub fn bases(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter_map(|l| {
            l.strip_prefix("FROM ")
                .or_else(|| l.trim_start().strip_prefix("image: "))
        })
        .filter_map(|l| l.split(' ').next())
        .filter(|image| image.contains('/') && !image.starts_with(OWN))
}

fn rewrite(
    text: &str,
    today: &str,
    digest: impl Fn(&str) -> Result<String, String>,
) -> Result<String, String> {
    let mut out = String::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(DATE) {
            let rest = rest.get(10..).ok_or("a date without a day")?;
            out += &format!("{DATE}{today}{rest}");
        } else if let Some(image) = bases(line).next() {
            let name = image.split('@').next().expect("a first part");
            let digest = digest(name)?;
            if !digest.starts_with("sha256:") {
                return Err(format!("{name}: no digest, but {digest:?}"));
            }
            out += &line.replacen(image, &format!("{name}@{digest}"), 1);
        } else {
            out += line;
        }
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> &'static Path {
        crate::root()
    }

    #[test]
    fn an_update_changes_the_digests_and_the_date_only() {
        let text = "# Images as of 2026-01-02; more\nFROM docker.io/library/a:1 AS a\nRUN x\nFROM a AS b\nFROM ghcr.io/c:2@sha256:00\n    image: x.io/d:3\n    image: own:${V}\n";
        let new = rewrite(text, "2027-03-04", |n| Ok(format!("sha256:{}", n.len()))).unwrap();
        assert_eq!(new, "# Images as of 2027-03-04; more\nFROM docker.io/library/a:1@sha256:21 AS a\nRUN x\nFROM a AS b\nFROM ghcr.io/c:2@sha256:11\n    image: x.io/d:3@sha256:8\n    image: own:${V}\n");
        assert!(rewrite(text, "2027-03-04", |_| Ok(String::new())).is_err());
    }

    #[test]
    fn every_base_image_is_named_by_its_content() {
        for file in FILES {
            let text = fs::read_to_string(root().join(file)).unwrap();
            assert!(text.lines().any(|l| l.starts_with(DATE)), "{file}");
            assert!(bases(&text).count() > 0, "{file}");
            for image in bases(&text) {
                let (_, digest) = image.split_once("@sha256:").expect(image);
                assert_eq!(digest.len(), 64, "{file}: {image}");
            }
            // Every other image is one of the drive.
            for l in text.lines() {
                if let Some(image) = l.trim_start().strip_prefix("image: ") {
                    assert!(
                        image.contains("@sha256:")
                            || image.starts_with("drive-")
                            || image.starts_with(OWN),
                        "{file}: {image}"
                    );
                }
            }
        }
    }

    /// The physical backups and the database belong to one version, with one
    /// C library.
    #[test]
    fn every_postgresql_is_the_same() {
        let mut all = Vec::new();
        for file in FILES {
            let text = fs::read_to_string(root().join(file)).unwrap();
            all.extend(
                bases(&text)
                    .filter(|i| i.contains("/postgres:"))
                    .map(String::from),
            );
        }
        assert_eq!(all.len(), 3, "{all:?}");
        assert!(all.iter().all(|i| *i == all[0]), "{all:?}");
        assert!(all[0].contains("-trixie@"), "{all:?}");
    }

    #[test]
    fn every_build_uses_the_same_compiler() {
        let read = |file: &str| fs::read_to_string(root().join(file)).unwrap();
        let toolchain = read("rust-toolchain.toml");
        let version = toolchain
            .lines()
            .find_map(|l| l.strip_prefix("channel = "))
            .unwrap()
            .trim_matches('"');
        for file in ["deploy/Containerfile", "deploy/worker/Containerfile"] {
            let image = read(file);
            assert!(image.contains(&format!("/rust:{version}-")), "{version}");
            assert!(image.contains(&format!("RUSTUP_TOOLCHAIN={version}\n")));
        }
        let (minor, _) = version.rsplit_once('.').unwrap();
        for file in ["Cargo.toml", "desktop/Cargo.toml"] {
            assert!(
                read(file).contains(&format!("rust-version = \"{minor}\"")),
                "{file}"
            );
        }
    }

    /// Every container has a limit for its log, its memory and its programs.
    /// Compose itself reads the files, so what a file includes counts.
    #[test]
    fn every_container_has_its_limits() {
        let deploy = root().join("deploy");
        for files in [
            &["compose.yaml"][..],
            &["compose.yaml", "try/compose.yaml"],
            &["shared/compose.yaml"],
            &["worker/compose.yaml"],
        ] {
            let mut c = Command::new("docker");
            c.current_dir(&deploy).arg("compose");
            for f in files {
                c.args(["-f", f]);
            }
            let out = c
                .args(["--profile", "*", "config", "--format", "json"])
                .env("DRIVE_HOST", "a.invalid")
                .env("ID_HOST", "b.invalid")
                .env("DRIVE_VERSION", "test")
                .env("EDGE_SUBNET", "10.0.0.0/8")
                .output();
            let Ok(out) = out else {
                assert!(
                    std::env::var("DRIVE_TEST_ALLOW_SKIP").is_ok_and(|v| v == "1"),
                    "docker is missing"
                );
                eprintln!("skipped: docker is missing");
                return;
            };
            assert!(
                out.status.success(),
                "{files:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let config: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let services = config["services"].as_object().unwrap();
            let worker = files[0].starts_with("worker/");
            assert!(services.len() >= if worker { 1 } else { 4 }, "{files:?}");
            if worker {
                // Apart from the service, and with nothing open.
                let w = &services["worker"];
                assert_eq!((services.len(), &w["read_only"]), (1, &true.into()));
                assert!(w["ports"].is_null() && w["secrets"].is_null());
                assert!(w["privileged"].is_null() && w["cap_add"].is_null());
                assert_ne!(config["name"], "drive");
                assert_eq!(w["volumes"].as_array().unwrap().len(), 1);
                assert_eq!(w["volumes"][0]["type"], "volume");
            }
            for (name, s) in services {
                assert!(
                    s["logging"]["options"]["max-size"].is_string(),
                    "{files:?}: the log of {name}"
                );
                assert!(
                    !s["mem_limit"].is_null() || s["oom_score_adj"] == -500,
                    "{files:?}: the memory of {name}"
                );
                assert!(!s["pids_limit"].is_null(), "{files:?}: programs of {name}");
                assert_eq!(
                    s["security_opt"][0], "no-new-privileges:true",
                    "{files:?}: {name}"
                );
                assert_eq!(s["cap_drop"][0], "ALL", "{files:?}: the rights of {name}");
            }
        }
    }
}
