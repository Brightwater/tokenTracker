use axum::{
    Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use sqlx::SqlitePool;

/// Builds the HTTP routes with a shared database connection pool.
pub fn router(pool: SqlitePool) -> Router {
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
        .with_state(pool)
}

/// Reports whether the service can complete a database query.
async fn health(State(pool): State<SqlitePool>) -> Result<&'static str, StatusCode> {
    crate::database::health_check(&pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok("ok\n")
}
