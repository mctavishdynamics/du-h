use clap::Parser;

/// Downloads links from the web for the people of a server, encrypted as they
/// come. It needs no key and no volume.
#[derive(Parser)]
struct Args {
    /// The address of the service inside the deployment.
    #[arg(long)]
    service: String,
    #[arg(long, default_value = "0.0.0.0:8091")]
    listen: String,
}

fn main() -> Result<(), String> {
    let args = Args::parse();
    drive_fetch::run(&args.service, &args.listen)
}
