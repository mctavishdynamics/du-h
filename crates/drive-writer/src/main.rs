//! drive-local: the client-only writer of milestone 1, for a local store.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use age::secrecy::SecretString;
use clap::{Args, Parser, Subcommand};
use drive_archive::catalog::NodeKind;
use drive_archive::kit::{Kit, KitFile};
use drive_archive::model::FLAG_SYSTEM;
use drive_archive::{crypto, ArchiveError, Id};
use drive_recover::destnames::CollisionPolicy;
use drive_recover::restore::RestoreOptions;
use drive_writer::state::{self, RecoveryStatus};
use drive_writer::upload::NativeUpload;
use drive_writer::{create_vault, Session, PROBE_NAME};

const UNREVIEWED: &str = "The protocol of this drive has not had its external review. Keep another copy of irreplaceable files.";

#[derive(Parser)]
#[command(
    name = "drive-local",
    version,
    about = "Create and change a drive vault in a local store, with no service"
)]
struct Cli {
    #[command(flatten)]
    device: Device,
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Device {
    /// The local store: a directory that is a storage root.
    #[arg(long, global = true, value_name = "DIR")]
    store: Option<PathBuf>,
    /// The encrypted device state file.
    #[arg(long, global = true, value_name = "FILE")]
    state: Option<PathBuf>,
    /// A file whose first line is the local unlock passphrase of the device
    /// state. It is not an account password.
    #[arg(long, global = true, value_name = "FILE")]
    unlock_file: Option<PathBuf>,
    /// The scrypt work factor of the device state, for tests.
    #[arg(long, global = true, hide = true)]
    unlock_work_factor: Option<u8>,
}

#[derive(Subcommand)]
enum Command {
    /// Create a vault and export its recovery kit.
    Create {
        /// Where to export the recovery kit. Keep it apart from this device.
        #[arg(long)]
        kit_out: PathBuf,
        /// The label of this device.
        #[arg(long, default_value = "first device")]
        label: String,
        /// Protect the kit with the passphrase in this file. A forgotten
        /// passphrase makes the kit useless.
        #[arg(long)]
        kit_passphrase_file: Option<PathBuf>,
    },
    /// Save the recovery kit again. This works until a saved kit passed
    /// verify-kit; from then on the device keeps no copy.
    ExportKit {
        /// Where to save the kit. Keep it apart from this device.
        #[arg(long)]
        kit_out: PathBuf,
        /// Protect the kit with the passphrase in this file.
        #[arg(long)]
        kit_passphrase_file: Option<PathBuf>,
    },
    /// Reopen the exported kit, check it with a challenge, and run the
    /// reader round trip on a probe version. Only then is recovery ready.
    VerifyKit {
        #[arg(long)]
        kit: PathBuf,
        #[arg(long)]
        kit_passphrase_file: Option<PathBuf>,
    },
    /// Show the vault, the head and the recovery status.
    Status,
    /// List the vault.
    Ls,
    /// Upload files or folders into a vault folder.
    Upload {
        #[arg(required = true)]
        sources: Vec<PathBuf>,
        #[arg(long, default_value = "/")]
        to: String,
    },
    /// Create a folder.
    Mkdir { path: String },
    /// Rename a file or folder.
    Rename { path: String, new_name: String },
    /// Move a file or folder into another folder.
    Mv { path: String, folder: String },
    /// Move a file or folder to trash.
    Trash { path: String },
    /// Restore from trash, by original path or node identifier.
    RestoreTrash { what: String },
    /// Make the version committed at a revision current again.
    RestoreVersion { path: String, revision: u64 },
    /// Write a head checkpoint signed by this device to a file.
    Checkpoint {
        #[arg(long)]
        out: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}

fn need<'a>(value: &'a Option<PathBuf>, flag: &str) -> Result<&'a PathBuf, ArchiveError> {
    value
        .as_ref()
        .ok_or_else(|| ArchiveError::invalid(format!("{flag} is required")))
}

fn unlock(device: &Device) -> Result<SecretString, ArchiveError> {
    match &device.unlock_file {
        Some(p) => state::read_passphrase_file(p),
        None => rpassword::prompt_password("Unlock passphrase of this device: ")
            .map(SecretString::from)
            .map_err(|e| ArchiveError::invalid(format!("cannot read the passphrase: {e}"))),
    }
}

fn run(cli: Cli) -> Result<(), ArchiveError> {
    let device = &cli.device;
    let store = need(&device.store, "--store")?.clone();
    let state_path = need(&device.state, "--state")?.clone();
    if let Command::Create {
        kit_out,
        label,
        kit_passphrase_file,
    } = &cli.command
    {
        return create(
            device,
            &store,
            &state_path,
            kit_out,
            label,
            kit_passphrase_file.as_deref(),
        );
    }
    let passphrase = unlock(device)?;
    let loaded = state::load(&state_path, passphrase.clone())?;
    let mut session = drive_writer::open(&store, loaded)?;
    let kept = kept_kit(&state_path);
    let result = match cli.command {
        Command::ExportKit {
            kit_out,
            kit_passphrase_file,
        } => export_kit(
            &mut session,
            &kept,
            &kit_out,
            kit_passphrase_file.as_deref(),
        ),
        other => command(&mut session, other, &store),
    };
    // The last verified head is kept even when the command failed later.
    state::save(
        &session.state,
        &state_path,
        passphrase,
        device.unlock_work_factor,
    )?;
    if session.state.status == RecoveryStatus::RecoveryReady {
        // The owner's saved kit passed the test, so this copy goes.
        if let Err(e) = fs::remove_file(&kept) {
            if e.kind() != std::io::ErrorKind::NotFound {
                eprintln!("note: cannot remove the kept kit {}: {e}", kept.display());
            }
        }
    } else if kept.exists() {
        eprintln!("note: recovery is not ready. Save the kit with export-kit, reopen it from there and run verify-kit.");
    } else {
        eprintln!("note: recovery is not ready, and this device keeps no copy of the kit. If you saved the kit, run verify-kit with it. If you did not, no kit can be made for this vault: create a new vault and copy the files into it.");
    }
    result
}

/// Where the device keeps the kit until a saved copy passed the test.
fn kept_kit(state_path: &Path) -> PathBuf {
    let mut name = state_path.as_os_str().to_owned();
    name.push(".kit");
    name.into()
}

/// Seals the kit with the unwrap key of this device.
fn keep_kit(st: &state::DeviceState, kit: &Kit, path: &Path) -> Result<(), ArchiveError> {
    let text = kit.render(None, None);
    let sealed = crypto::seal(text.as_bytes(), &[&st.keys()?.device_unwrap.recipient()]);
    let mut file = state::open_private(path)?;
    file.write_all(&sealed)
        .and_then(|_| file.sync_all())
        .map_err(|e| ArchiveError::access(format!("cannot keep the kit: {e}")))
}

fn export_kit(
    s: &mut Session,
    kept: &Path,
    kit_out: &Path,
    pass: Option<&Path>,
) -> Result<(), ArchiveError> {
    let sealed = fs::read(kept).map_err(|_| {
        ArchiveError::missing("this device keeps no copy of the kit: it was tested, or an earlier version of this program created the vault")
    })?;
    let text = crypto::open(&sealed, &[&s.keys.device_unwrap], 1 << 20)?;
    let text = std::str::from_utf8(&text).map_err(|_| ArchiveError::malformed("the kept kit"))?;
    let KitFile::Open(kit) = Kit::parse(text)? else {
        return Err(ArchiveError::malformed("the kept kit"));
    };
    write_kit(&kit, kit_out, pass, None)?;
    if s.state.status == RecoveryStatus::Created {
        s.state.status = RecoveryStatus::KitExported;
    }
    println!("saved the recovery kit to {}", kit_out.display());
    println!("next: reopen the kit from where you keep it and run verify-kit --kit <path>");
    Ok(())
}

/// Writes the kit to a new file that only the owner can read.
fn write_kit(
    kit: &Kit,
    kit_out: &Path,
    pass: Option<&Path>,
    work_factor: Option<u8>,
) -> Result<(), ArchiveError> {
    let pass = pass.map(state::read_passphrase_file).transpose()?;
    let text = kit.render(pass, work_factor);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(kit_out).map_err(|e| {
        ArchiveError::access(format!("cannot save the kit to {}: {e}", kit_out.display()))
    })?;
    file.write_all(text.as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|e| ArchiveError::access(e.to_string()))
}

fn create(
    device: &Device,
    store: &Path,
    state_path: &Path,
    kit_out: &Path,
    label: &str,
    kit_pass: Option<&Path>,
) -> Result<(), ArchiveError> {
    if state_path.exists() {
        return Err(ArchiveError::invalid(format!(
            "{} exists; this device already has a vault",
            state_path.display()
        )));
    }
    if kit_out.exists() {
        return Err(ArchiveError::invalid(format!(
            "{} exists; the kit is never written over a file",
            kit_out.display()
        )));
    }
    let passphrase = unlock(device)?;
    let created = create_vault(store, label)?;
    let mut st = created.state;
    state::save(
        &st,
        state_path,
        passphrase.clone(),
        device.unlock_work_factor,
    )?;
    println!("created vault {} with revision 1", st.vault_id);
    // Until a saved kit is tested, a lost file must not leave a vault that
    // can have no kit.
    keep_kit(&st, &created.kit, &kept_kit(state_path))?;
    write_kit(&created.kit, kit_out, kit_pass, device.unlock_work_factor).map_err(|e| {
        e.context("the vault exists and this device keeps the kit; save it with export-kit")
    })?;
    st.status = RecoveryStatus::KitExported;
    state::save(&st, state_path, passphrase, device.unlock_work_factor)?;
    println!("exported the recovery kit to {}", kit_out.display());
    println!("No operator or support person can restore your files without this kit or an enrolled device.");
    println!(
        "Keep two copies in separate places, such as an offline medium and a password manager."
    );
    if same_file_system(kit_out, state_path) {
        println!("warning: the kit is on the same file system as this device's own data. Copy it somewhere else.");
    }
    println!("{UNREVIEWED}");
    println!("next: reopen the kit from where you keep it and run verify-kit --kit <path>");
    Ok(())
}

#[cfg(unix)]
fn same_file_system(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let dev = |p: &Path| {
        fs::metadata(
            p.parent()
                .filter(|d| !d.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )
        .ok()
        .map(|m| m.dev())
    };
    matches!((dev(a), dev(b)), (Some(x), Some(y)) if x == y)
}

#[cfg(not(unix))]
fn same_file_system(_: &Path, _: &Path) -> bool {
    false
}

fn command(s: &mut Session, command: Command, store: &Path) -> Result<(), ArchiveError> {
    match command {
        Command::Create { .. } | Command::ExportKit { .. } => unreachable!("handled before"),
        Command::VerifyKit {
            kit,
            kit_passphrase_file,
        } => verify_kit(s, &kit, kit_passphrase_file.as_deref(), store),
        Command::Status => {
            let (n, d) = s.head();
            println!("vault {}", s.state.vault_id);
            println!("device {} ({})", s.state.device_id, s.state.device_label);
            println!("head revision {n} ({})", d.short());
            println!("recovery: {:?}", s.state.status);
            println!("{UNREVIEWED}");
            Ok(())
        }
        Command::Ls => {
            print_tree(s, s.state.root(), 0);
            Ok(())
        }
        Command::Upload { sources, to } => {
            for src in sources {
                let r = s.upload(&src, &to)?;
                println!(
                    "uploaded {}: {} files, {} new versions, {} folders, {} bytes in revision {}",
                    src.display(),
                    r.files,
                    r.new_versions,
                    r.folders,
                    r.bytes,
                    r.revision
                );
                for issue in r.skipped {
                    println!("  skipped {}: {}", issue.path.display(), issue.reason);
                }
            }
            Ok(())
        }
        Command::Mkdir { path } => s.mkdir(&path).map(|_| println!("created {path}")),
        Command::Rename { path, new_name } => s
            .rename(&path, &new_name)
            .map(|_| println!("renamed {path} to {new_name}")),
        Command::Mv { path, folder } => s
            .move_to(&path, &folder)
            .map(|_| println!("moved {path} into {folder}")),
        Command::Trash { path } => s.trash(&path).map(|_| println!("moved {path} to trash")),
        Command::RestoreTrash { what } => s
            .restore_from_trash(&what)
            .map(|_| println!("restored {what} from trash")),
        Command::RestoreVersion { path, revision } => s
            .restore_version(&path, revision)
            .map(|_| println!("the version of {path} from revision {revision} is current again")),
        Command::Checkpoint { out } => {
            fs::write(&out, s.checkpoint()).map_err(|e| ArchiveError::access(e.to_string()))?;
            println!(
                "wrote a checkpoint of revision {} to {}",
                s.head().0,
                out.display()
            );
            Ok(())
        }
    }
}

fn print_tree(s: &Session, folder: Id, depth: usize) {
    for n in s.catalog.children(folder) {
        if n.purged || n.trashed.is_some() || n.flags & FLAG_SYSTEM != 0 {
            continue;
        }
        let indent = "  ".repeat(depth);
        match n.kind {
            NodeKind::Folder => {
                println!("{indent}{}/", n.name_text());
                print_tree(s, n.id, depth + 1);
            }
            NodeKind::File => println!(
                "{indent}{}  (revision {}, {} retained)",
                n.name_text(),
                n.current_version().map_or(0, |v| v.revision),
                n.retained_versions().count()
            ),
        }
    }
}

/// Reopens the kit, decrypts a fresh challenge with it, matches its trust
/// anchor and vault, uploads the probe and restores it with the reader
/// code from the kit and the store alone.
fn verify_kit(
    s: &mut Session,
    kit_path: &Path,
    pass: Option<&Path>,
    store: &Path,
) -> Result<(), ArchiveError> {
    let text = fs::read_to_string(kit_path).map_err(|e| {
        ArchiveError::access(format!("cannot reopen the kit {}: {e}", kit_path.display()))
    })?;
    let kit: Kit = match Kit::parse(&text)? {
        KitFile::Open(k) => k,
        protected => {
            let p = match pass {
                Some(p) => state::read_passphrase_file(p)?,
                None => SecretString::from(
                    rpassword::prompt_password("Kit passphrase: ")
                        .map_err(|e| ArchiveError::invalid(e.to_string()))?,
                ),
            };
            protected.unlock(p)?
        }
    };
    s.check_kit(&kit)?;
    println!("the kit opens this vault and decrypted a fresh challenge");

    // The probe version in the reserved system area.
    s.ensure_probe()?;
    let path = Session::probe_path();
    let probe_bytes = s.probe_bytes();

    let common = drive_recover::CommonOptions {
        key_file: kit_path.to_path_buf(),
        passphrase_file: pass.map(Path::to_path_buf),
        sources: vec![store.display().to_string()],
        include_system: true,
        ..Default::default()
    };
    let opened = drive_recover::open(&common).map_err(|o| {
        ArchiveError::invalid(format!("the reader round trip failed: {:?}", o.items))
    })?;
    let out = std::env::temp_dir().join(format!("drive-probe-{}", Id::random().hex()));
    let opts = RestoreOptions {
        output: out.clone(),
        path: Some(path.clone()),
        version_revision: None,
        current_only: true,
        include_trash: false,
        include_system: true,
        collision: CollisionPolicy::Skip,
        windows_names: false,
        salvage: false,
    };
    let (report, outcomes) = drive_recover::restore::restore(&opened, &opts);
    let restored = fs::read(out.join(PROBE_NAME));
    let _ = fs::remove_dir_all(&out);
    if !outcomes.items.is_empty() || report.written_files != 1 {
        return Err(ArchiveError::invalid(format!(
            "the reader round trip failed: {:?}",
            outcomes.items
        )));
    }
    if restored.ok().as_deref() != Some(probe_bytes.as_slice()) {
        return Err(ArchiveError::invalid(
            "the reader round trip restored other bytes than the probe",
        ));
    }
    s.state.status = RecoveryStatus::RecoveryReady;
    println!("the reader restored the probe with only the kit and the store: recovery is ready");
    Ok(())
}
