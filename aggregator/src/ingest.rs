use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use sqlx::{Row, SqliteConnection, SqlitePool};
use token_tracker_protocol::{
    Batch, ChatTotal, Checkpoint, Event, MAX_BATCH, QuotaReading, Resume, Tokens,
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
    eprintln!("Ingestion database error: {error}");
    (StatusCode::SERVICE_UNAVAILABLE, "database unavailable")
}

/// Returns zero for a new collector and the durable sequence for a returning collector.
pub async fn checkpoint(
    State(pool): State<SqlitePool>,
    Path(id): Path<String>,
) -> Result<Json<Checkpoint>, ApiError> {
    let sequence =
        sqlx::query_scalar("SELECT last_committed_sequence FROM collectors WHERE collector_id = ?")
            .bind(id)
            .fetch_optional(&pool)
            .await
            .map_err(database_error)?
            .unwrap_or(0);
    Ok(Json(Checkpoint {
        last_committed_sequence: sequence,
    }))
}

/// Returns one consistent database snapshot of the chat totals and completed days used to identify missing events.
pub async fn resume(
    State(pool): State<SqlitePool>,
    Path(id): Path<String>,
) -> Result<Json<Resume>, ApiError> {
    let mut tx = pool.begin().await.map_err(database_error)?;
    let mut result = Resume {
        last_committed_sequence: sqlx::query_scalar(
            "SELECT last_committed_sequence FROM collectors WHERE collector_id=?",
        )
        .bind(&id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?
        .unwrap_or(0),
        ..Resume::default()
    };
    let latest = "WITH ranked AS (
        SELECT *, row_number() OVER (PARTITION BY client, session_id, model, model_provider
            ORDER BY sequence_number DESC) AS rank FROM chat_usage_readings WHERE collector_id=?
        ) SELECT * FROM ranked WHERE rank=1";
    for row in sqlx::query(latest)
        .bind(&id)
        .fetch_all(&mut *tx)
        .await
        .map_err(database_error)?
    {
        result.chats.insert(ChatTotal {
            client: row.get("client"),
            session_id: row.get("session_id"),
            model: row.get("model"),
            provider: row.get("model_provider"),
            message_count: row.get("message_count"),
            tokens: Tokens {
                input: row.get("input_tokens"),
                output: row.get("output_tokens"),
                cache_read: row.get("cache_read_tokens"),
                cache_write: row.get("cache_write_tokens"),
                reasoning: row.get("reasoning_tokens"),
            },
        });
    }
    result.completed_days = sqlx::query_scalar(
        "SELECT DISTINCT usage_date FROM daily_model_usage WHERE collector_id=?",
    )
    .bind(&id)
    .fetch_all(&mut *tx)
    .await
    .map_err(database_error)?
    .into_iter()
    .collect();
    tx.commit().await.map_err(database_error)?;
    Ok(Json(result))
}

/// Rejects a stale poll and commits consecutive events together with the collector checkpoint.
pub async fn append(
    State(pool): State<SqlitePool>,
    Path(id): Path<String>,
    Json(batch): Json<Batch>,
) -> Result<Json<Checkpoint>, ApiError> {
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

    let mut tx = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(database_error)?;
    sqlx::query("INSERT INTO collectors (collector_id) VALUES (?) ON CONFLICT DO NOTHING")
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;

    let mut last: i64 =
        sqlx::query_scalar("SELECT last_committed_sequence FROM collectors WHERE collector_id = ?")
            .bind(&id)
            .fetch_one(&mut *tx)
            .await
            .map_err(database_error)?;
    if batch.first_sequence != last.saturating_add(1) {
        return Err((StatusCode::CONFLICT, "poll the current checkpoint"));
    }

    for (offset, event) in batch.events.into_iter().enumerate() {
        let sequence = batch.first_sequence + offset as i64;
        store(&mut tx, &id, sequence, event).await?;
        last = sequence;
    }

    sqlx::query("UPDATE collectors SET last_committed_sequence = ? WHERE collector_id = ?")
        .bind(last)
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
    tx.commit().await.map_err(database_error)?;
    Ok(Json(Checkpoint {
        last_committed_sequence: last,
    }))
}

/// Writes one observation, resolving a provider account only when the source identified one.
async fn store(
    db: &mut SqliteConnection,
    id: &str,
    seq: i64,
    event: Event,
) -> Result<(), ApiError> {
    match event {
        Event::Chat {
            observed_at_ms,
            session_id,
            usage,
        } => {
            let insert = "INSERT INTO chat_usage_readings
                (collector_id, sequence_number, observed_at_ms, session_id, client, model, model_provider,
                 input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens, message_count, estimated_cost_usd)
                VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)";
            sqlx::query(insert)
                .bind(id)
                .bind(seq)
                .bind(observed_at_ms)
                .bind(session_id)
                .bind(usage.client)
                .bind(usage.model)
                .bind(usage.provider)
                .bind(usage.tokens.input)
                .bind(usage.tokens.output)
                .bind(usage.tokens.cache_read)
                .bind(usage.tokens.cache_write)
                .bind(usage.tokens.reasoning)
                .bind(usage.message_count)
                .bind(usage.estimated_cost_usd)
                .execute(db)
                .await
                .map_err(database_error)?;
        }
        Event::Day {
            observed_at_ms,
            date,
            cost_is_complete,
            rows,
        } => {
            if rows.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "empty day"));
            }
            for usage in rows {
                let insert = "INSERT INTO daily_model_usage
                    (collector_id, sequence_number, observed_at_ms, usage_date, client, model, model_provider,
                     input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens, message_count, estimated_cost_usd, day_cost_is_complete)
                    VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)";
                sqlx::query(insert)
                    .bind(id)
                    .bind(seq)
                    .bind(observed_at_ms)
                    .bind(&date)
                    .bind(usage.client)
                    .bind(usage.model)
                    .bind(usage.provider.unwrap_or_default())
                    .bind(usage.tokens.input)
                    .bind(usage.tokens.output)
                    .bind(usage.tokens.cache_read)
                    .bind(usage.tokens.cache_write)
                    .bind(usage.tokens.reasoning)
                    .bind(usage.message_count)
                    .bind(usage.estimated_cost_usd)
                    .bind(cost_is_complete)
                    .execute(&mut *db)
                    .await
                    .map_err(database_error)?;
            }
        }
        Event::Quota(reading) => store_quota(db, id, seq, reading).await?,
    }
    Ok(())
}

/// Stores each reported quota window under the provider account when known.
async fn store_quota(
    db: &mut SqliteConnection,
    id: &str,
    seq: i64,
    reading: QuotaReading,
) -> Result<(), ApiError> {
    let QuotaReading {
        observed_at_ms,
        source_at_ms,
        provider,
        provider_account_id,
        client,
        session_id,
        limit_id,
        windows,
    } = reading;
    if windows.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "empty quota observation"));
    }
    let mut account = None;
    if let Some(external_id) = provider_account_id {
        let upsert = "INSERT INTO accounts (provider, provider_account_id)
                    VALUES (?,?) ON CONFLICT(provider, provider_account_id) DO UPDATE SET provider = excluded.provider RETURNING account_id";
        account = Some(
            sqlx::query_scalar::<_, i64>(upsert)
                .bind(&provider)
                .bind(external_id)
                .fetch_one(&mut *db)
                .await
                .map_err(database_error)?,
        );
    }
    for window in windows {
        let insert = "INSERT INTO quota_readings
                    (collector_id, sequence_number, observed_at_ms, source_at_ms, provider, account_id, client, session_id, limit_id,
                     window_name, window_minutes, resets_at_ms, used_percent)
                     VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)";
        sqlx::query(insert)
            .bind(id)
            .bind(seq)
            .bind(observed_at_ms)
            .bind(source_at_ms)
            .bind(&provider)
            .bind(account)
            .bind(&client)
            .bind(&session_id)
            .bind(&limit_id)
            .bind(window.name)
            .bind(window.minutes)
            .bind(window.resets_at_ms)
            .bind(window.used_percent)
            .execute(&mut *db)
            .await
            .map_err(database_error)?;
    }
    Ok(())
}
