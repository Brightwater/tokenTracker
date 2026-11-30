use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    Router,
    extract::{FromRef, State},
    http::StatusCode,
    routing::{get, post},
};
use sqlx::SqlitePool;

/// Shared application state carrying the SQLite pool and live collector heartbeat timestamps.
#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    collector_seen: Arc<RwLock<HashMap<String, i64>>>,
}

impl AppState {
    /// Creates application state for a database pool with an empty heartbeat table.
    pub fn new(pool: SqlitePool) -> Self {
        Self {
            pool,
            collector_seen: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Records the current UTC millisecond timestamp as the last contact time for one collector.
    pub fn record_collector_seen(&self, collector_id: &str) {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        if let Ok(mut seen) = self.collector_seen.write() {
            seen.insert(collector_id.to_owned(), now_ms);
        }
    }

    /// Returns a snapshot copy of all in-memory collector heartbeat timestamps.
    pub fn collector_seen_snapshot(&self) -> HashMap<String, i64> {
        self.collector_seen
            .read()
            .map(|seen| seen.clone())
            .unwrap_or_default()
    }
}

impl FromRef<AppState> for SqlitePool {
    /// Extracts the SQLite pool for handlers that do not inspect collector heartbeat state.
    fn from_ref(state: &AppState) -> Self {
        state.pool.clone()
    }
}

/// Builds the HTTP routes with a shared database connection pool and heartbeat tracker.
pub fn router(pool: SqlitePool) -> Router {
    let state = AppState::new(pool);
    Router::new()
        .route("/health", get(health))
        .route("/v1/dashboard", get(crate::dashboard::get))
        .route("/v1/prices", get(crate::pricing::get))
        .route("/v2/collectors/{id}/resume", get(crate::ingest::resume))
        .route(
            "/v2/collectors/{id}/checkpoint",
            get(crate::ingest::checkpoint),
        )
        .route("/v2/collectors/{id}/events", post(crate::ingest::append))
        .with_state(state)
}

/// Reports whether the service can complete a database query.
async fn health(State(pool): State<SqlitePool>) -> Result<&'static str, StatusCode> {
    crate::database::health_check(&pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok("ok\n")
}
