use std::{error::Error, io};

use token_tracker_aggregator::{
    config::{self, Config},
    database, routes,
};
use tokio::net::TcpListener;

/// Runs the aggregator HTTP service until the operating system requests shutdown.
fn main() -> Result<(), Box<dyn Error>> {
    let config = config::load()?;
    run(config)
}

/// Opens the database, serves requests, and closes the pool after HTTP shutdown.
#[tokio::main]
async fn run(config: Config) -> Result<(), Box<dyn Error>> {
    let listener = TcpListener::bind(config.listen_address).await?;
    let shutdown = shutdown_signal()?;
    let pool = database::connect(&config.database_path).await?;
    let app = routes::router(pool.clone());

    eprintln!("Aggregator listening on http://{}", listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await?;

    pool.close().await;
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
