//! drive-recover: restore a vault from raw objects and one recovery kit.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand, ValueEnum};
use drive_recover::destnames::CollisionPolicy;
use drive_recover::outcome::{Outcome, Outcomes};
use drive_recover::restore::{self, RestoreOptions};
use drive_recover::{shown, CommonOptions};

#[derive(Parser)]
#[command(
    name = "drive-recover",
    version,
    about = "Discover, verify and restore a drive vault with only its recovery kit and read access to storage",
    long_about = "Discover, verify and restore a drive vault with only its recovery kit and read access to storage.\n\nThe reader needs no service, account, token or database. It only reads the given sources and never writes to them.\n\nExit codes: 0 complete, 2 usage, 10 wrong key, 11 insufficient access, 12 unsupported format, 20 missing objects, 21 missing revision, 22 damaged ciphertext, 23 conflicting histories, 30 incomplete restore, 31 destination problem."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args, Clone)]
struct Common {
    /// The recovery kit file. Key material is accepted only as a file path.
    #[arg(long, value_name = "FILE")]
    key_file: PathBuf,
    /// A file whose first line is the passphrase of a protected kit.
    /// Without it, the reader asks on the terminal.
    #[arg(long, value_name = "FILE")]
    passphrase_file: Option<PathBuf>,
    /// A storage root: a local directory that holds the archive or a copy of
    /// it, or s3://bucket/prefix. The prefix remaps the locators of a root
    /// that was copied to another bucket. Give several to combine roots and
    /// replicas.
    #[arg(
        long = "source",
        value_name = "DIR|s3://BUCKET/PREFIX",
        required = true
    )]
    sources: Vec<String>,
    /// The S3 endpoint, such as https://fsn1.your-objectstorage.com. Without
    /// it, the profile's endpoint_url, else AWS.
    #[arg(long, value_name = "URL")]
    endpoint: Option<String>,
    /// The S3 region. Without it, the profile's region, else us-east-1.
    #[arg(long)]
    region: Option<String>,
    /// The profile of the local AWS-compatible credential file that holds
    /// read-only credentials.
    #[arg(long, default_value = "default")]
    profile: String,
    /// How long to try again when the storage does not answer, in seconds.
    #[arg(long, value_name = "SECONDS", default_value_t = 600)]
    retry_seconds: u64,
    /// Put the bucket in the host name instead of the path.
    #[arg(long)]
    virtual_hosted: bool,
    /// Follow the branch of a fork whose path holds the revision with this
    /// digest prefix. Without it, the reader stops at a fork.
    #[arg(long, value_name = "DIGEST")]
    branch: Option<String>,
    /// Use the catalog at this revision instead of the head.
    #[arg(long, value_name = "N")]
    revision: Option<u64>,
    /// Start at the snapshot of this revision, when an earlier revision is
    /// lost. The reader says which snapshots can be used.
    #[arg(long, value_name = "N")]
    from_snapshot: Option<u64>,
    /// A saved head checkpoint, the only basis for a freshness claim.
    #[arg(long, value_name = "FILE")]
    checkpoint: Option<PathBuf>,
    /// Include the reserved system area of the vault.
    #[arg(long)]
    include_system: bool,
}

impl Common {
    fn options(&self) -> CommonOptions {
        CommonOptions {
            key_file: self.key_file.clone(),
            passphrase_file: self.passphrase_file.clone(),
            sources: self.sources.clone(),
            branch: self.branch.clone(),
            revision: self.revision,
            from_snapshot: self.from_snapshot,
            checkpoint: self.checkpoint.clone(),
            include_system: self.include_system,
            s3: drive_recover::s3::S3Options {
                endpoint: self.endpoint.clone(),
                region: self.region.clone(),
                profile: self.profile.clone(),
                addressing: if self.virtual_hosted {
                    drive_recover::s3::Addressing::Virtual
                } else {
                    drive_recover::s3::Addressing::Path
                },
                keys: None,
                patience: std::time::Duration::from_secs(self.retry_seconds),
            },
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Collision {
    Skip,
    KeepBoth,
    Overwrite,
}

#[derive(Subcommand)]
enum Command {
    /// Find the vault, check the kit and the format, verify history across
    /// all sources, and report roots, revisions, lag, gaps and forks.
    Inspect {
        #[command(flatten)]
        common: Common,
    },
    /// List folders, files, retained versions and trash from the catalog
    /// alone, without fetching originals.
    List {
        #[command(flatten)]
        common: Common,
    },
    /// Check that every object of the selected versions exists and
    /// authenticates.
    Verify {
        #[command(flatten)]
        common: Common,
        /// Verify only this vault path and its subtree.
        #[arg(long)]
        path: Option<String>,
        /// Read every byte and check every whole-file digest.
        #[arg(long)]
        full: bool,
    },
    /// Restore a version, a subtree or the whole vault with every retained
    /// version into an output folder. Running it again resumes.
    Restore {
        #[command(flatten)]
        common: Common,
        /// The output folder.
        #[arg(long)]
        output: PathBuf,
        /// Restore only this vault path: a folder or one file.
        #[arg(long)]
        path: Option<String>,
        /// Restore only the version committed at this revision. --path names
        /// its file, or a folder to take each file that it committed.
        #[arg(long, value_name = "REVISION")]
        version: Option<u64>,
        /// Restore only current versions.
        #[arg(long)]
        current_only: bool,
        /// Also restore trash, into a folder for restored trash.
        #[arg(long)]
        include_trash: bool,
        /// What to do when the output already holds an entry with the name.
        #[arg(long, value_enum, default_value = "skip")]
        collision: Collision,
        /// Apply the Windows naming rules, for a destination that will move
        /// to Windows later.
        #[arg(long)]
        windows_names: bool,
        /// Start even when the output has less free space than the restore
        /// needs.
        #[arg(long)]
        ignore_space: bool,
        /// Also write what can be read of damaged versions into a separate
        /// folder, named as unverified.
        #[arg(long)]
        salvage: bool,
    },
    /// Write the recovered catalog, without content, to a file for scripts.
    /// To bring the content and its versions into a new vault, use
    /// `drive import-recovered` on the desktop.
    ExportCatalog {
        #[command(flatten)]
        common: Common,
        /// The file to write.
        #[arg(long)]
        output: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            let code = if e.use_stderr() {
                Outcome::Usage.code()
            } else {
                0
            };
            let _ = e.print();
            return ExitCode::from(code as u8);
        }
    };
    let code = run(cli.command);
    ExitCode::from(code as u8)
}

fn finish(mut outcomes: Outcomes, more: Outcomes) -> i32 {
    for (o, r) in more.items {
        outcomes.add(o, r);
    }
    outcomes.print();
    outcomes.exit_code()
}

fn run(command: Command) -> i32 {
    let common = match &command {
        Command::Inspect { common }
        | Command::List { common }
        | Command::Verify { common, .. }
        | Command::Restore { common, .. }
        | Command::ExportCatalog { common, .. } => common.options(),
    };
    let mut opened = match drive_recover::open(&common) {
        Ok(o) => o,
        Err(outcomes) => {
            outcomes.print();
            return outcomes.exit_code();
        }
    };
    let base = std::mem::take(&mut opened.outcomes);
    drive_recover::print_skipped_operations(&opened, matches!(command, Command::Inspect { .. }));
    match command {
        Command::Inspect { .. } => {
            drive_recover::inspect(&opened);
            finish(base, Outcomes::default())
        }
        Command::List { .. } => {
            drive_recover::list(&opened, common.include_system);
            finish(base, Outcomes::default())
        }
        Command::Verify { path, full, .. } => {
            let more =
                drive_recover::verify(&mut opened, path.as_deref(), full, common.include_system);
            finish(base, more)
        }
        Command::Restore {
            output,
            path,
            version,
            current_only,
            include_trash,
            collision,
            windows_names,
            salvage,
            ignore_space,
            ..
        } => {
            let opts = RestoreOptions {
                output,
                path,
                version_revision: version,
                current_only,
                include_trash,
                include_system: common.include_system,
                collision: match collision {
                    Collision::Skip => CollisionPolicy::Skip,
                    Collision::KeepBoth => CollisionPolicy::KeepBoth,
                    Collision::Overwrite => CollisionPolicy::Overwrite,
                },
                windows_names,
                salvage,
                ignore_space,
            };
            let (report, more) = restore::restore(&opened, &opts);
            print_restore(&opened, &report);
            finish(base, more)
        }
        Command::ExportCatalog { output, .. } => {
            let mut more = Outcomes::default();
            match drive_recover::export_catalog(&opened, &output, common.include_system) {
                Ok(n) => println!("wrote {n} catalog entries to {}", output.display()),
                Err(e) => more.add(Outcome::DestinationProblem, e),
            }
            finish(base, more)
        }
    }
}

fn print_restore(opened: &drive_recover::Opened, report: &restore::RestoreReport) {
    println!(
        "restore of vault {} at revision {}",
        opened.archive.bootstrap.vault_id, opened.catalog.revision
    );
    println!("  freshness: {}", opened.freshness);
    if let Some(p) = &report.probe {
        println!("  destination: {}", p.describe());
    }
    println!(
        "  {} files written ({} bytes), {} folders created, {} entries unchanged, {} changes",
        report.written_files,
        report.written_bytes,
        report.created_folders,
        report.unchanged,
        report.changes()
    );
    for m in &report.mapped {
        println!(
            "  mapped: {} <- {} ({})",
            shown(&m.written_path),
            shown(&String::from_utf8_lossy(&m.original_name)),
            shown(&m.reason)
        );
    }
    for s in &report.skipped {
        println!("  not restored: {}", shown(s));
    }
    for s in &report.salvaged {
        println!("  salvaged, unverified: {}", shown(s));
    }
    for p in &report.long_paths {
        println!("  warning: path longer than 260 characters: {}", shown(p));
    }
    match report.trash_left {
        0 => {}
        1 => println!("  1 item in the trash was not restored; add --include-trash to restore it"),
        n => println!(
            "  {n} items in the trash were not restored; add --include-trash to restore them"
        ),
    }
}
