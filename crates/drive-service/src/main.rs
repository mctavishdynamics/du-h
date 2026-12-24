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
    /// Make the first target of the configuration the main one without a
    /// check, because the former one is lost. What only that one had is lost.
    AcceptNewPrimary { id: String },
    /// Go on without a target that is lost for good and that is not in the
    /// configuration any more. What only that one had is lost.
    AcceptLostTarget { id: String },
    /// Test what the provider of one target can do, in a folder of its own
    /// there, and keep the dated report for the page Storage and copies. It
    /// works beside the running service.
    QualifyTarget { id: String },
    /// Take in a vault that the storage holds and the database does not know,
    /// as after the loss of the database and all its backups. Stop the
    /// service first.
    AdoptVault {
        /// The identifier, as in the name of its record in the storage.
        vault: String,
        /// The subject of the owner at the identity provider.
        #[arg(long)]
        account: String,
        /// It is a shared folder. Its people have to be invited again.
        #[arg(long)]
        shared: bool,
    },
    /// Give the vaults of one account to another, as after the loss or a new
    /// address of the identity provider. Stop the service first. An account is
    /// `<issuer>|<subject>`.
    MoveAccount {
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
    },
    /// Let an account open the console of a service with several accounts. It
    /// works beside the running service. The role opens no vault.
    AddAdministrator {
        /// The subject at the identity provider.
        subject: String,
    },
    /// Take that role away, from the next request on.
    RemoveAdministrator {
        subject: String,
        /// Also when nobody can open the console then.
        #[arg(long)]
        also_the_last: bool,
    },
    /// Invite an account with storage of its own. Prints the code once.
    InviteAccount {
        /// What it may store, in bytes; without it, the quota of the
        /// configuration.
        #[arg(long)]
        quota_bytes: Option<u64>,
    },
    /// List the accounts with their identifiers and states.
    Accounts,
    /// Suspend an account: it reads and exports, and stores nothing new.
    SuspendAccount { account: String },
    /// Lift a suspension.
    ResumeAccount { account: String },
    /// Close an account after the waiting time of the configuration. All its
    /// vaults are deleted then.
    CloseAccount {
        account: String,
        /// Each vault that is lost, as `accounts` lists them.
        #[arg(long = "vault")]
        vaults: Vec<String>,
    },
    /// Take a closure back.
    ReopenAccount { account: String },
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
                    "{id}: {} checked, {} copied, {} repaired, {} lost, {} purged, {} not readable, {} unexplained",
                    r.checked,
                    r.copied,
                    r.repaired,
                    r.lost.len(),
                    r.purged,
                    r.unreadable.len(),
                    r.unexplained.len()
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
    if let Some(Command::QualifyTarget { id }) = args.command {
        return match drive_service::qualify::run(&config, &id).await {
            Ok(r) => {
                for f in &r.flags {
                    let note = f.note.as_deref().map(|n| format!(": {n}"));
                    let needed = match f.needed {
                        true if f.result != "yes" => " (the service needs this)",
                        _ => "",
                    };
                    println!(
                        "{:8} {}{needed}{}",
                        f.result,
                        f.name,
                        note.unwrap_or_default()
                    );
                }
                if r.fit {
                    println!("{id} has everything that the service needs");
                    ExitCode::SUCCESS
                } else {
                    println!("{id} lacks something that the service needs");
                    ExitCode::FAILURE
                }
            }
            Err(e) => {
                eprintln!("drive-service: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let done = match args.command {
        Some(Command::AcceptNewPrimary { id }) => Some(
            drive_service::accept_new_primary(&config, &id)
                .await
                .map(|()| format!("{id} is the main storage; start the service")),
        ),
        Some(Command::AcceptLostTarget { id }) => Some(
            drive_service::accept_lost_target(&config, &id)
                .await
                .map(|n| format!("forgot {n} copies at {id}; start the service")),
        ),
        Some(Command::AdoptVault {
            vault,
            account,
            shared,
        }) => Some(
            drive_service::adopt_vault(&config, &vault, &account, shared)
                .await
                .map(|n| {
                    format!("took in the vault {vault} with {n} revisions; start the service")
                }),
        ),
        Some(Command::MoveAccount { from, to }) => Some(
            drive_service::move_account(&config, &from, &to)
                .await
                .map(|v| format!("moved {} to {to}: {}", from, v.join(", "))),
        ),
        Some(Command::AddAdministrator { subject }) => Some(
            drive_service::accounts::command::add_administrator(&config, &subject)
                .await
                .map(|()| format!("{subject} can open the console")),
        ),
        Some(Command::RemoveAdministrator {
            subject,
            also_the_last,
        }) => Some(
            drive_service::accounts::command::remove_administrator(
                &config,
                &subject,
                also_the_last,
            )
            .await
            .map(|()| format!("{subject} cannot open the console any more")),
        ),
        Some(Command::InviteAccount { quota_bytes }) => {
            Some(drive_service::accounts::command::invite(&config, quota_bytes).await)
        }
        Some(Command::Accounts) => Some(drive_service::accounts::command::list(&config).await),
        Some(Command::SuspendAccount { account }) => Some(
            drive_service::accounts::command::change(&config, &account, "suspend", Vec::new())
                .await,
        ),
        Some(Command::ResumeAccount { account }) => Some(
            drive_service::accounts::command::change(&config, &account, "resume", Vec::new()).await,
        ),
        Some(Command::CloseAccount { account, vaults }) => {
            Some(drive_service::accounts::command::change(&config, &account, "close", vaults).await)
        }
        Some(Command::ReopenAccount { account }) => Some(
            drive_service::accounts::command::change(&config, &account, "reopen", Vec::new()).await,
        ),
        _ => None,
    };
    if let Some(done) = done {
        return match done {
            Ok(text) => {
                println!("{text}");
                ExitCode::SUCCESS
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
