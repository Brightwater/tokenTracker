pub mod config;
pub mod dashboard;
pub mod database;
pub mod ingest;
pub mod pricing;
pub mod quota;
pub mod routes;

use std::{
    error::Error,
    future::Future,
    net::SocketAddr,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::net::TcpListener;
use tracing::info;

/// Returns the current UTC wall-clock timestamp in Unix milliseconds.
pub(crate) fn current_time_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// Opens SQLite, binds the HTTP listener, serves until `shutdown` resolves, and closes the pool cleanly.
pub async fn serve_until(
    listen_address: SocketAddr,
    database_path: &Path,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), Box<dyn Error>> {
    let pool = database::connect(database_path).await?;
    let pricing_task = pricing::start_background_refresh(pool.clone());
    let listener = TcpListener::bind(listen_address).await?;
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

/// Runs the aggregator synchronously on a dedicated Tokio runtime until `stop` becomes `true`.
pub fn run_embedded(
    listen_address: SocketAddr,
    database_path: &Path,
    stop: Arc<AtomicBool>,
) -> Result<(), Box<dyn Error>> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(serve_until(listen_address, database_path, async move {
        while !stop.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }))
}
