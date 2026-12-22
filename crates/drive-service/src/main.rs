//! drive-service: serves the drive protocol behind the TLS proxy.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

#[derive(Parser)]
#[command(version, about = "The service of the drive")]
struct Args {
    /// The configuration file.
    #[arg(long, short)]
    config: PathBuf,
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
    let config = match drive_service::config::Config::load(&args.config) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("drive-service: {e}");
            return ExitCode::from(2);
        }
    };
    match drive_service::serve(config).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("drive-service: {e}");
            ExitCode::FAILURE
        }
    }
}
