//! drive-service: serves the drive protocol behind the TLS proxy.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about = "The service of the drive")]
struct Args {
    /// The configuration file.
    #[arg(long, short)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Bring one target up to date and compare everything on it with its
    /// digest; copy what is missing and repair what is damaged from the
    /// other targets. Stop the service first. Do this before a target
    /// becomes the first one in the configuration.
    CheckTarget { id: String },
    /// Print the schema version of this service and the oldest one whose
    /// service can work with it. Needs no configuration.
    Schema,
    /// Send a test message to the address in `[alerts]`.
    TestAlert,
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();
    if let Some(Command::Schema) = args.command {
        use drive_service::db::{OLDEST_SERVICE, SCHEMA_VERSION};
        println!("{SCHEMA_VERSION} {OLDEST_SERVICE}");
        return ExitCode::SUCCESS;
    }
    let Some(config) = args.config else {
        eprintln!("drive-service: name the configuration file with --config");
        return ExitCode::from(2);
    };
    let config = match drive_service::config::Config::load(&config) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("drive-service: {e}");
            return ExitCode::from(2);
        }
    };
    if let Some(Command::TestAlert) = args.command {
        return match drive_service::test_alert(&config).await {
            Ok(()) => {
                println!("the test message was accepted");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("drive-service: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if let Some(Command::CheckTarget { id }) = args.command {
        return match drive_service::check_target(&config, &id).await {
            Ok(r) => {
                println!(
                    "{id}: {} checked, {} copied, {} repaired, {} lost, {} purged, {} not readable",
                    r.checked,
                    r.copied,
                    r.repaired,
                    r.lost.len(),
                    r.purged,
                    r.unreadable.len()
                );
                if r.lost.is_empty() && r.unreadable.is_empty() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                }
            }
            Err(e) => {
                eprintln!("drive-service: {e}");
                ExitCode::FAILURE
            }
        };
    }
    match drive_service::serve(config).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("drive-service: {e}");
            ExitCode::FAILURE
        }
    }
}
