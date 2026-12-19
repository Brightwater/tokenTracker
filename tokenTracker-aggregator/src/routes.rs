use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use axum::{
    Router,
    extract::{FromRef, State},
    http::StatusCode,
    routing::{get, post},
};
use sqlx::SqlitePool;
use token_tracker_protocol::{ACTIVE_CHAT_WINDOW_MS, LiveActivity};

/// Maximum tolerated forward clock skew from a collector before ignoring a future-dated activity.
const MAX_CLOCK_SKEW_MS: i64 = 60_000;

/// Shared application state carrying the SQLite pool, collector heartbeats, and ephemeral live chat activity.
#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    collector_seen: Arc<RwLock<HashMap<String, i64>>>,
    live_activities: Arc<RwLock<HashMap<String, Vec<LiveActivity>>>>,
}

impl AppState {
    /// Creates application state for a database pool with empty heartbeat and live activity tables.
    pub fn new(pool: SqlitePool) -> Self {
        Self {
            pool,
            collector_seen: Arc::new(RwLock::new(HashMap::new())),
            live_activities: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Records the current UTC millisecond timestamp as the last contact time for one collector.
    pub fn record_collector_seen(&self, collector_id: &str) {
        let now_ms = crate::current_time_ms();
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

    /// Replaces one collector's ephemeral live activity list and refreshes its heartbeat.
    pub fn update_collector_activities(&self, collector_id: &str, activities: Vec<LiveActivity>) {
        self.record_collector_seen(collector_id);
        if let Ok(mut map) = self.live_activities.write() {
            if activities.is_empty() {
                map.remove(collector_id);
            } else {
                map.insert(collector_id.to_owned(), activities);
            }
        }
    }

    /// Returns non-expired live activities keyed by `(collector_id, client, session_id)`.
    pub fn live_activities_snapshot(
        &self,
        now_ms: i64,
    ) -> HashMap<(String, String, String), (String, i64)> {
        let mut active = HashMap::new();
        let Ok(map) = self.live_activities.read() else {
            return active;
        };
        for (collector_id, items) in map.iter() {
            for item in items {
                let age_ms = now_ms.saturating_sub(item.updated_at_ms);
                if item.updated_at_ms > 0
                    && (-MAX_CLOCK_SKEW_MS..=ACTIVE_CHAT_WINDOW_MS).contains(&age_ms)
                {
                    active.insert(
                        (
                            collector_id.clone(),
                            item.client.to_ascii_lowercase(),
                            item.session_id.clone(),
                        ),
                        (item.status.clone(), item.updated_at_ms),
                    );
                }
            }
        }
        active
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
        .route(
            "/v2/collectors/{id}/activity",
            post(crate::ingest::update_activity),
        )
        .with_state(state)
}

/// Reports whether the service can complete a database query.
async fn health(State(pool): State<SqlitePool>) -> Result<&'static str, StatusCode> {
    crate::database::health_check(&pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok("ok\n")
}
