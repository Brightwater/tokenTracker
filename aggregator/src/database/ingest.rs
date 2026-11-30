use sqlx::{Row, SqliteConnection, SqlitePool};
use token_tracker_protocol::{
    AccountRef, Batch, ChatTotal, Checkpoint, Event, QuotaReading, Resume, Tokens,
};

use super::BEGIN_IMMEDIATE_SQL;

/// Loads a SQL file from `aggregator/sql/ingest/` at compile time.
macro_rules! ingest_sql {
    ($file:literal) => {
        include_str!(concat!("../../sql/ingest/", $file))
    };
}

const COLLECTOR_SEQUENCE_SQL: &str = ingest_sql!("collector-sequence.sql");

/// Failure modes returned while appending a collector batch.
pub enum AppendError {
    SequenceConflict,
    Database(sqlx::Error),
}

impl From<sqlx::Error> for AppendError {
    /// Wraps a SQLx error as a database failure during batch append.
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

/// Returns zero for a new collector and the last committed sequence for a returning collector.
pub async fn checkpoint(pool: &SqlitePool, collector_id: &str) -> Result<Checkpoint, sqlx::Error> {
    let sequence = sqlx::query_scalar(COLLECTOR_SEQUENCE_SQL)
        .bind(collector_id)
        .fetch_optional(pool)
        .await?
        .unwrap_or(0);
    Ok(Checkpoint {
        last_committed_sequence: sequence,
    })
}

/// Reads one consistent snapshot of a collector's sequence, latest chat totals, and completed days.
pub async fn resume(pool: &SqlitePool, collector_id: &str) -> Result<Resume, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let mut result = Resume {
        last_committed_sequence: sqlx::query_scalar(COLLECTOR_SEQUENCE_SQL)
            .bind(collector_id)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(0),
        ..Resume::default()
    };

    for row in sqlx::query(ingest_sql!("collector-latest-chats.sql"))
        .bind(collector_id)
        .fetch_all(&mut *tx)
        .await?
    {
        result.chats.insert(ChatTotal {
            client: row.get("client"),
            session_id: row.get("session_id"),
            model: row.get("model"),
            provider: row.get("model_provider"),
            message_count: row.get("message_count"),
            source_at_ms: row.get("source_at_ms"),
            activity: row.get("activity"),
            tokens: Tokens {
                input: row.get("input_tokens"),
                output: row.get("output_tokens"),
                cache_read: row.get("cache_read_tokens"),
                cache_write: row.get("cache_write_tokens"),
                reasoning: row.get("reasoning_tokens"),
            },
        });
    }

    result.completed_days = sqlx::query_scalar(ingest_sql!("collector-completed-days.sql"))
        .bind(collector_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();

    tx.commit().await?;
    Ok(result)
}

/// Atomically verifies sequence continuity, writes all events in `batch`, and advances the checkpoint.
pub async fn append(
    pool: &SqlitePool,
    collector_id: &str,
    batch: Batch,
) -> Result<Checkpoint, AppendError> {
    let mut tx = pool.begin_with(BEGIN_IMMEDIATE_SQL).await?;
    sqlx::query(ingest_sql!("ensure-collector.sql"))
        .bind(collector_id)
        .execute(&mut *tx)
        .await?;

    let mut last: i64 = sqlx::query_scalar(COLLECTOR_SEQUENCE_SQL)
        .bind(collector_id)
        .fetch_one(&mut *tx)
        .await?;
    if batch.first_sequence != last.saturating_add(1) {
        return Err(AppendError::SequenceConflict);
    }

    for (offset, event) in batch.events.into_iter().enumerate() {
        let sequence = batch.first_sequence + offset as i64;
        store_event(&mut tx, collector_id, sequence, event).await?;
        last = sequence;
    }

    sqlx::query(ingest_sql!("update-collector-sequence.sql"))
        .bind(last)
        .bind(collector_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    Ok(Checkpoint {
        last_committed_sequence: last,
    })
}

/// Writes one event into its corresponding table inside the active batch transaction.
async fn store_event(
    db: &mut SqliteConnection,
    collector_id: &str,
    seq: i64,
    event: Event,
) -> Result<(), sqlx::Error> {
    match event {
        Event::Chat {
            observed_at_ms,
            source_at_ms,
            activity,
            session_id,
            account,
            usage,
        } => {
            let account_id = resolve_account(db, account.as_ref()).await?;
            sqlx::query(ingest_sql!("insert-chat-reading.sql"))
                .bind(collector_id)
                .bind(seq)
                .bind(observed_at_ms)
                .bind(source_at_ms)
                .bind(activity)
                .bind(session_id)
                .bind(usage.client)
                .bind(usage.model)
                .bind(usage.provider)
                .bind(account_id)
                .bind(usage.tokens.input)
                .bind(usage.tokens.output)
                .bind(usage.tokens.cache_read)
                .bind(usage.tokens.cache_write)
                .bind(usage.tokens.reasoning)
                .bind(usage.message_count)
                .bind(usage.estimated_cost_usd)
                .execute(db)
                .await?;
        }
        Event::Day {
            observed_at_ms,
            date,
            cost_is_complete,
            rows,
        } => {
            for usage in rows {
                sqlx::query(ingest_sql!("insert-daily-model-usage.sql"))
                    .bind(collector_id)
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
                    .await?;
            }
        }
        Event::Quota(reading) => store_quota(db, collector_id, seq, reading).await?,
    }
    Ok(())
}

/// Stores each reported quota window under the provider account when known.
async fn store_quota(
    db: &mut SqliteConnection,
    collector_id: &str,
    seq: i64,
    reading: QuotaReading,
) -> Result<(), sqlx::Error> {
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

    let account = match provider_account_id {
        Some(external_id) => Some(upsert_account(db, &provider, &external_id).await?),
        None => None,
    };

    for window in windows {
        sqlx::query(ingest_sql!("insert-quota-reading.sql"))
            .bind(collector_id)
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
            .await?;
    }
    Ok(())
}

/// Resolves an optional external account reference into its internal account ID.
async fn resolve_account(
    db: &mut SqliteConnection,
    account: Option<&AccountRef>,
) -> Result<Option<i64>, sqlx::Error> {
    match account {
        Some(account) => Ok(Some(
            upsert_account(db, &account.provider, &account.provider_account_id).await?,
        )),
        None => Ok(None),
    }
}

/// Inserts or looks up a provider account and returns its internal ID.
async fn upsert_account(
    db: &mut SqliteConnection,
    provider: &str,
    external_id: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(ingest_sql!("upsert-account.sql"))
        .bind(provider)
        .bind(external_id)
        .fetch_one(db)
        .await
}
