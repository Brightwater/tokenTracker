use std::{error::Error, io};

use token_tracker_aggregator::{
    config::{self, Config},
    serve_until,
};
use tracing_subscriber::EnvFilter;

/// Runs the aggregator HTTP service until the operating system requests shutdown.
fn main() -> Result<(), Box<dyn Error>> {
    init_logging();
    let config = config::load()?;
    run(config)
}

/// Initializes stdout logging with `RUST_LOG` overrides and an info default for this service.
fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("tokenTracker_aggregator=info,token_tracker_aggregator=info,warn")
    });
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

/// Opens the database, serves requests, and closes the pool after HTTP shutdown.
#[tokio::main]
async fn run(config: Config) -> Result<(), Box<dyn Error>> {
    let shutdown = shutdown_signal()?;
    serve_until(config.listen_address, &config.database_path, shutdown).await
}

/// Registers Unix interrupt and termination signals before the server starts accepting requests.
#[cfg(unix)]
fn shutdown_signal() -> io::Result<impl Future<Output = ()> + Send + 'static> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;

    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {},
            _ = terminate.recv() => {},
        }
    })
}

/// Registers the Windows console interrupt handler for graceful shutdown.
#[cfg(windows)]
fn shutdown_signal() -> io::Result<impl Future<Output = ()> + Send + 'static> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        interrupt.recv().await;
    })
}
