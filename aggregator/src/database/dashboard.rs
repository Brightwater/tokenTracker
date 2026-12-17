use sqlx::{Row, SqliteConnection, SqlitePool, sqlite::SqliteRow};
use token_tracker_protocol::{
    Tokens,
    dashboard::{ChatId, ChatModel, ModelPrice},
};

use super::pricing as db_pricing;

/// Loads a SQL file from `aggregator/sql/dashboard/` at compile time.
macro_rules! dashboard_sql {
    ($file:literal) => {
        include_str!(concat!("../../sql/dashboard/", $file))
    };
}

/// Distinguishes connection readiness failures from snapshot query failures.
pub enum SnapshotError {
    Unavailable(sqlx::Error),
    Query(sqlx::Error),
}

/// Result of loading a consistent dashboard snapshot against an optional client revision.
pub enum Snapshot {
    NotModified,
    Data(Box<SnapshotData>),
}

/// Raw database rows loaded within one consistent read transaction for the dashboard.
pub struct SnapshotData {
    pub revision: i64,
    pub collectors: i64,
    pub collector_statuses: Vec<CollectorStatusRow>,
    pub chats: Vec<ChatModel>,
    pub days: Vec<DailyModelRow>,
    pub activity: Vec<ChatActivityRow>,
    pub quota: Vec<QuotaSample>,
    pub quota_history: Vec<QuotaHistoryRow>,
    pub collector_accounts: Vec<CollectorAccountRow>,
    pub chat_deltas: Vec<ChatDeltaRow>,
    pub prices: Vec<ModelPrice>,
}

/// One collector's persisted activity summary before merging live in-memory heartbeats.
pub struct CollectorStatusRow {
    pub collector_id: String,
    pub last_event_ms: i64,
    pub chats: i64,
}

/// One aggregated daily model row with client and optional provider hint for pricing and subscription scoping.
pub struct DailyModelRow {
    pub date: String,
    pub client: String,
    pub model: String,
    pub provider: Option<String>,
    pub tokens: Tokens,
}

/// One hourly chat activity bucket with optional provider hint for centralized API pricing.
pub struct ChatActivityRow {
    pub chat: ChatId,
    pub model: String,
    pub provider: Option<String>,
    pub hour_ms: i64,
    pub tokens: Tokens,
}

/// One recent quota sample row before formatting its display account label.
pub struct QuotaSample {
    pub provider: String,
    pub account_id: Option<i64>,
    pub provider_account_id: Option<String>,
    pub quota_collector_id: Option<String>,
    pub window: String,
    pub limit: String,
    pub time_ms: i64,
    pub reset_ms: Option<i64>,
    pub used: f64,
}

/// One raw quota reading within the estimation lookback window.
pub struct QuotaHistoryRow {
    pub collector_id: String,
    pub provider: String,
    pub account_id: Option<i64>,
    pub provider_account_id: Option<String>,
    pub limiter: String,
    pub window_name: String,
    pub window_minutes: Option<i64>,
    pub time_ms: i64,
    pub resets_at_ms: Option<i64>,
    pub used_percent: f64,
}

/// One distinct `(collector, provider, account)` combination ever observed in `quota_readings`.
pub struct CollectorAccountRow {
    pub collector_id: String,
    pub provider: String,
    pub account_id: Option<i64>,
    pub provider_account_id: Option<String>,
}

/// One changed chat reading within the estimation lookback window, paired with its prior totals.
pub struct ChatDeltaRow {
    pub collector_id: String,
    pub client: String,
    pub session_id: Option<String>,
    pub model: String,
    pub model_provider: Option<String>,
    pub account_id: Option<i64>,
    pub observed_at_ms: i64,
    pub total_tokens: i64,
    pub prior_tokens: Option<i64>,
    pub token_deltas: Option<Tokens>,
    pub cost_delta: Option<f64>,
}

/// Loads one consistent dashboard snapshot unless the database revision matches `cached_revision`.
pub async fn load_snapshot(
    pool: &SqlitePool,
    cached_revision: Option<i64>,
) -> Result<Snapshot, SnapshotError> {
    let mut tx = pool.begin().await.map_err(SnapshotError::Unavailable)?;

    let revision: i64 = sqlx::query_scalar(dashboard_sql!("revision.sql"))
        .fetch_one(&mut *tx)
        .await
        .map_err(SnapshotError::Unavailable)?;

    if cached_revision == Some(revision) {
        return Ok(Snapshot::NotModified);
    }

    let data = query_snapshot(&mut tx, revision)
        .await
        .map_err(SnapshotError::Query)?;
    tx.commit().await.map_err(SnapshotError::Query)?;
    Ok(Snapshot::Data(Box::new(data)))
}

/// Runs all dashboard snapshot queries inside the caller's read transaction.
async fn query_snapshot(
    db: &mut SqliteConnection,
    revision: i64,
) -> Result<SnapshotData, sqlx::Error> {
    let collectors = sqlx::query_scalar(dashboard_sql!("collector-count.sql"))
        .fetch_one(&mut *db)
        .await?;

    let collector_statuses = sqlx::query(dashboard_sql!("collector-statuses.sql"))
        .map(|row: SqliteRow| CollectorStatusRow {
            collector_id: row.get("collector_id"),
            last_event_ms: row.get("last_event_ms"),
            chats: row.get("chat_count"),
        })
        .fetch_all(&mut *db)
        .await?;

    let chats = sqlx::query(dashboard_sql!("latest-chats.sql"))
        .map(|row: SqliteRow| {
            let chat = chat_id(&row);
            let last_active_at_ms = resolve_last_active_at_ms(&row, chat.session.as_deref());
            ChatModel {
                chat,
                model: row.get("model"),
                provider: row.get("model_provider"),
                tokens: token_counts(&row),
                messages: row.get("message_count"),
                usd: row.get("estimated_cost_usd"),
                last_active_at_ms,
                activity: None,
                title: row.get("title"),
            }
        })
        .fetch_all(&mut *db)
        .await?;

    let days = sqlx::query(dashboard_sql!("daily-model-usage.sql"))
        .map(|row: SqliteRow| DailyModelRow {
            date: row.get("usage_date"),
            client: row.get("client"),
            model: row.get("model"),
            provider: row.get("model_provider"),
            tokens: token_counts(&row),
        })
        .fetch_all(&mut *db)
        .await?;

    let activity = sqlx::query(dashboard_sql!("chat-activity.sql"))
        .map(|row: SqliteRow| ChatActivityRow {
            chat: chat_id(&row),
            model: row.get("model"),
            provider: row.get("model_provider"),
            hour_ms: row.get("hour_ms"),
            tokens: token_counts(&row),
        })
        .fetch_all(&mut *db)
        .await?;

    let quota = sqlx::query(dashboard_sql!("quota-samples.sql"))
        .map(|row: SqliteRow| QuotaSample {
            provider: row.get("provider"),
            account_id: row.get("account_id"),
            provider_account_id: row.get("provider_account_id"),
            quota_collector_id: row.get("quota_collector_id"),
            window: row.get("window_name"),
            limit: row.get("limiter"),
            time_ms: row.get("time_ms"),
            reset_ms: row.get("resets_at_ms"),
            used: row.get("used_percent"),
        })
        .fetch_all(&mut *db)
        .await?;

    let quota_history = sqlx::query(dashboard_sql!("quota-history.sql"))
        .map(|row: SqliteRow| QuotaHistoryRow {
            collector_id: row.get("collector_id"),
            provider: row.get("provider"),
            account_id: row.get("account_id"),
            provider_account_id: row.get("provider_account_id"),
            limiter: row.get("limiter"),
            window_name: row.get("window_name"),
            window_minutes: row.get("window_minutes"),
            time_ms: row.get("time_ms"),
            resets_at_ms: row.get("resets_at_ms"),
            used_percent: row.get("used_percent"),
        })
        .fetch_all(&mut *db)
        .await?;

    let collector_accounts = sqlx::query(dashboard_sql!("collector-accounts.sql"))
        .map(|row: SqliteRow| CollectorAccountRow {
            collector_id: row.get("collector_id"),
            provider: row.get("provider"),
            account_id: row.get("account_id"),
            provider_account_id: row.get("provider_account_id"),
        })
        .fetch_all(&mut *db)
        .await?;

    let chat_deltas = sqlx::query(dashboard_sql!("chat-deltas.sql"))
        .map(|row: SqliteRow| {
            let prior_tokens: Option<i64> = row.get("prior_tokens");
            let token_deltas = prior_tokens.map(|_| Tokens {
                input: row.get("input_delta"),
                output: row.get("output_delta"),
                cache_read: row.get("cache_read_delta"),
                cache_write: row.get("cache_write_delta"),
                reasoning: row.get("reasoning_delta"),
            });
            ChatDeltaRow {
                collector_id: row.get("collector_id"),
                client: row.get("client"),
                session_id: row.get("session_id"),
                model: row.get("model"),
                model_provider: row.get("model_provider"),
                account_id: row.get("account_id"),
                observed_at_ms: row.get("observed_at_ms"),
                total_tokens: row.get("total_tokens"),
                prior_tokens,
                token_deltas,
                cost_delta: row.get("cost_delta"),
            }
        })
        .fetch_all(&mut *db)
        .await?;

    let prices = db_pricing::list_prices_on(&mut *db).await?;

    Ok(SnapshotData {
        revision,
        collectors,
        collector_statuses,
        chats,
        days,
        activity,
        quota,
        quota_history,
        collector_accounts,
        chat_deltas,
        prices,
    })
}

/// Identifies a conversation within its collector and agent client.
fn chat_id(row: &SqliteRow) -> ChatId {
    ChatId {
        collector: row.get("collector_id"),
        client: row.get("client"),
        session: row.get("session_id"),
    }
}

/// Reads Tokscale's five additive token categories from a SQLite row.
fn token_counts(row: &SqliteRow) -> Tokens {
    Tokens {
        input: row.get("input_tokens"),
        output: row.get("output_tokens"),
        cache_read: row.get("cache_read_tokens"),
        cache_write: row.get("cache_write_tokens"),
        reasoning: row.get("reasoning_tokens"),
    }
}

/// Resolves a chat's last-active timestamp from file mtime, post-backfill scan time, or Codex rollout ID.
fn resolve_last_active_at_ms(row: &SqliteRow, session_id: Option<&str>) -> i64 {
    if let Some(source_at_ms) = row.get::<Option<i64>, _>("source_at_ms")
        && source_at_ms > 0
    {
        return source_at_ms;
    }
    let observed_at_ms: i64 = row.get("observed_at_ms");
    let first_observed_at_ms: i64 = row.get("first_observed_at_ms");
    if observed_at_ms > first_observed_at_ms {
        return observed_at_ms;
    }
    session_id.and_then(parse_rollout_timestamp_ms).unwrap_or(0)
}

/// Parses Codex's `rollout-YYYY-MM-DDTHH-MM-SS-...` session prefix into UTC Unix milliseconds.
fn parse_rollout_timestamp_ms(session_id: &str) -> Option<i64> {
    let rest = session_id.strip_prefix("rollout-")?;
    if rest.len() < 19 {
        return None;
    }
    let b = rest.as_bytes();
    if b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b'-' || b[16] != b'-' {
        return None;
    }
    let year: i64 = rest[0..4].parse().ok()?;
    let month: u32 = rest[5..7].parse().ok()?;
    let day: u32 = rest[8..10].parse().ok()?;
    let hour: i64 = rest[11..13].parse().ok()?;
    let minute: i64 = rest[14..16].parse().ok()?;
    let second: i64 = rest[17..19].parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3_600 + minute * 60 + second;
    Some(secs * 1_000)
}

/// Converts a Gregorian `(year, month, day)` date to days since 1970-01-01 using Howard Hinnant's algorithm.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}
