use std::{error::Error, io};

use token_tracker_aggregator::{
    config::{self, Config},
    database, pricing, routes,
};
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

/// Runs the aggregator HTTP service until the operating system requests shutdown.
fn main() -> Result<(), Box<dyn Error>> {
    init_logging();
    let config = config::load()?;
    run(config)
}

/// Initializes stdout logging with `RUST_LOG` overrides and an info default for this service.
fn init_logging() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("token_tracker_aggregator=info,warn"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

/// Opens the database, serves requests, and closes the pool after HTTP shutdown.
#[tokio::main]
async fn run(config: Config) -> Result<(), Box<dyn Error>> {
    let pool = database::connect(&config.database_path).await?;
    let pricing_task = pricing::start_background_refresh(pool.clone()).await;
    let listener = TcpListener::bind(config.listen_address).await?;
    let shutdown = shutdown_signal()?;
    let app = routes::router(pool.clone());

    info!(address = %listener.local_addr()?, "aggregator listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await?;

    pricing_task.abort();
    pool.close().await;
    info!("aggregator shut down cleanly");
    Ok(())
}

/// Registers Unix interrupt and termination signals before the server starts accepting requests.
#[cfg(unix)]
fn shutdown_signal() -> io::Result<impl Future<Output = ()>> {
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
fn shutdown_signal() -> io::Result<impl Future<Output = ()>> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        interrupt.recv().await;
    })
}
