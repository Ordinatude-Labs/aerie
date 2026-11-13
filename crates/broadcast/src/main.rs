//! The `aerie-broadcast` command line.
//!
//! The token is the one Settings → Management shows once. It is read from the environment when
//! possible, so it does not appear in a process list, and it is never logged.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;

/// The separate read-only broadcast process.
#[derive(Parser)]
#[command(name = "aerie-broadcast", version, about)]
struct Args {
    /// The hub address, for example http://127.0.0.1:8787.
    #[arg(long, env = "AERIE_HUB", default_value = aerie_broadcast::DEFAULT_HUB)]
    hub: String,
    /// The address Plex and a browser reach.
    #[arg(
        long,
        env = "AERIE_BROADCAST_LISTEN",
        default_value = aerie_broadcast::DEFAULT_LISTEN
    )]
    listen: String,
    /// The public URL written into discovery and the lineup; derived from the request when absent.
    #[arg(long, env = "AERIE_BROADCAST_PUBLIC_URL")]
    public_url: Option<String>,
    /// The broadcast token from Settings → Management.
    #[arg(long, env = "AERIE_BROADCAST_TOKEN", hide_env_values = true)]
    token: String,
    /// Frame width.
    #[arg(long, default_value_t = 1280)]
    width: u32,
    /// Frame height.
    #[arg(long, default_value_t = 720)]
    height: u32,
    /// Frames per second.
    #[arg(long, default_value_t = 8)]
    fps: u32,
    /// Seconds an encoder keeps running after the last viewer leaves.
    #[arg(long, default_value_t = 30)]
    linger: u64,
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let args = Args::parse();
    let mut config = aerie_broadcast::Config::new(args.token);
    config.hub = args.hub;
    config.listen = args.listen;
    config.public_url = args.public_url;
    config.width = args.width;
    config.height = args.height;
    config.fps = args.fps;
    config.linger = Duration::from_secs(args.linger);
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("aerie-broadcast: no runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(aerie_broadcast::run(config)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(code = error.code(), error = %error, "broadcast failed");
            ExitCode::FAILURE
        }
    }
}
