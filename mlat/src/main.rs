use std::{path::PathBuf, process::ExitCode, time::Duration};

use clap::Parser;
use oceania_mlat::{Options, run};

/// Takes part in MLAT: sends the server the raw messages it asks for, with their exact times.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// The receiver's Beast output.
    #[arg(long, value_name = "HOST:PORT")]
    input: String,
    #[arg(long, value_name = "HOST:PORT")]
    server: String,
    #[arg(long, value_name = "NAME")]
    user: String,
    #[arg(long)]
    uuid: String,
    /// The antenna's position, in degrees and in metres above the ellipsoid. feed.oceania.watch puts in
    /// the one set on the website.
    #[arg(long, allow_negative_numbers = true)]
    lat: f64,
    #[arg(long, allow_negative_numbers = true)]
    lon: f64,
    #[arg(long, allow_negative_numbers = true)]
    alt: f64,
    /// Keep how the server sees this receiver in this file (JSON).
    #[arg(long, value_name = "PATH")]
    stats: Option<PathBuf>,
    /// Seconds between two lines about it in the log.
    #[arg(long, default_value_t = 900, value_parser = clap::value_parser!(u64).range(1..))]
    log_every: u64,
}

fn main() -> ExitCode {
    let c = Cli::parse();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("the async runtime starts");
    runtime.block_on(run(Options {
        input: c.input,
        server: c.server,
        user: c.user,
        uuid: c.uuid,
        lat: c.lat,
        lon: c.lon,
        alt: c.alt,
        stats: c.stats,
        log_every: Duration::from_secs(c.log_every),
    }));
    ExitCode::FAILURE
}
