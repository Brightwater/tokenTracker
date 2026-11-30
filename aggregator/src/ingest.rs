use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use token_tracker_protocol::{Batch, Checkpoint, Event, LiveActivity, MAX_BATCH, Resume};
use tracing::error;

use crate::{
    database::ingest::{self, AppendError},
    routes::AppState,
};

type ApiError = (StatusCode, &'static str);

/// Maps invalid readings to client errors and leaves transient database failures retryable.
fn database_error(error: sqlx::Error) -> ApiError {
    if let Some(db) = error.as_database_error()
        && (db.is_check_violation() || db.is_unique_violation())
    {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid or conflicting reading",
        );
    }
    error!(error = %error, "ingestion database error");
    (StatusCode::SERVICE_UNAVAILABLE, "database unavailable")
}

/// Validates batch sequence bounds and rejects empty day or quota payloads before opening a write transaction.
fn validate_batch(batch: &Batch) -> Result<(), ApiError> {
    if batch.events.is_empty()
        || batch.events.len() > MAX_BATCH
        || batch.first_sequence < 1
        || batch
            .first_sequence
            .checked_add(batch.events.len() as i64 - 1)
            .is_none()
    {
        return Err((StatusCode::BAD_REQUEST, "invalid batch bounds"));
    }

    for event in &batch.events {
        match event {
            Event::Day { rows, .. } if rows.is_empty() => {
                return Err((StatusCode::BAD_REQUEST, "empty day"));
            }
            Event::Quota(reading) if reading.windows.is_empty() => {
                return Err((StatusCode::BAD_REQUEST, "empty quota observation"));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Returns zero for a new collector and the durable sequence for a returning collector.
pub async fn checkpoint(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Checkpoint>, ApiError> {
    state.record_collector_seen(&id);
    let checkpoint = ingest::checkpoint(&state.pool, &id)
        .await
        .map_err(database_error)?;
    Ok(Json(checkpoint))
}

/// Returns one consistent database snapshot of the chat totals and completed days used to identify missing events.
pub async fn resume(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Resume>, ApiError> {
    state.record_collector_seen(&id);
    let result = ingest::resume(&state.pool, &id)
        .await
        .map_err(database_error)?;
    Ok(Json(result))
}

/// Rejects a stale poll and commits consecutive events together with the collector checkpoint.
pub async fn append(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(batch): Json<Batch>,
) -> Result<Json<Checkpoint>, ApiError> {
    state.record_collector_seen(&id);
    validate_batch(&batch)?;
    let checkpoint =
        ingest::append(&state.pool, &id, batch)
            .await
            .map_err(|error| match error {
                AppendError::SequenceConflict => {
                    (StatusCode::CONFLICT, "poll the current checkpoint")
                }
                AppendError::Database(err) => database_error(err),
            })?;
    Ok(Json(checkpoint))
}

/// Updates a collector's ephemeral in-memory live chat activities without writing to SQLite.
pub async fn update_activity(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(activities): Json<Vec<LiveActivity>>,
) -> StatusCode {
    state.update_collector_activities(&id, activities);
    StatusCode::NO_CONTENT
}
