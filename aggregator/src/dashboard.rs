use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use sqlx::{Row, SqliteConnection, SqlitePool, sqlite::SqliteRow};
use token_tracker_protocol::{
    Tokens,
    dashboard::{
        ChatActivity, ChatId, ChatModel, DailyModel, Dashboard, QuotaEstimate, QuotaPoint,
    },
};

/// Loads a SQL file from `aggregator/sql/dashboard/` at compile time.
macro_rules! dashboard_sql {
    ($file:literal) => {
        include_str!(concat!("../sql/dashboard/", $file))
    };
}

/// Returns a consistent snapshot of usage for the native dashboard.
pub async fn get(
    State(pool): State<SqlitePool>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let mut tx = pool.begin().await.map_err(|error| {
        eprintln!("Dashboard transaction failed: {error}");
        StatusCode::SERVICE_UNAVAILABLE
    })?;

    let revision: i64 = sqlx::query_scalar(dashboard_sql!("revision.sql"))
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;

    let etag = format!("\"{revision}\"");
    if headers
        .get(header::IF_NONE_MATCH)
        .is_some_and(|tag| tag == etag.as_str())
    {
        return Ok(StatusCode::NOT_MODIFIED.into_response());
    }

    let data = snapshot(&mut tx).await.map_err(|error| {
        eprintln!("Dashboard query failed: {error}");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    tx.commit().await.map_err(|error| {
        eprintln!("Dashboard commit failed: {error}");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    Ok(([(header::ETAG, etag)], Json(data)).into_response())
}

/// Reads cumulative totals, completed days, observed chat growth, and recent account samples within one snapshot transaction.
async fn snapshot(db: &mut SqliteConnection) -> Result<Dashboard, sqlx::Error> {
    let collectors = sqlx::query_scalar(dashboard_sql!("collector-count.sql"))
        .fetch_one(&mut *db)
        .await?;

    let chats = sqlx::query(dashboard_sql!("latest-chats.sql"))
        .map(|row: SqliteRow| ChatModel {
            chat: chat_id(&row),
            model: row.get("model"),
            provider: row.get("model_provider"),
            tokens: token_counts(&row),
            messages: row.get("message_count"),
            usd: row.get("estimated_cost_usd"),
        })
        .fetch_all(&mut *db)
        .await?;

    let days = sqlx::query(dashboard_sql!("daily-model-usage.sql"))
        .map(|row: SqliteRow| DailyModel {
            date: row.get("usage_date"),
            model: row.get("model"),
            tokens: token_counts(&row),
        })
        .fetch_all(&mut *db)
        .await?;

    let activity = sqlx::query(dashboard_sql!("chat-activity.sql"))
        .map(|row: SqliteRow| ChatActivity {
            chat: chat_id(&row),
            model: row.get("model"),
            hour_ms: row.get("hour_ms"),
            tokens: token_counts(&row),
        })
        .fetch_all(&mut *db)
        .await?;

    let quota = sqlx::query(dashboard_sql!("quota-samples.sql"))
        .map(|row: SqliteRow| {
            let provider: String = row.get("provider");
            let account = quota_account_label(
                &provider,
                row.get("account_id"),
                row.get("provider_account_id"),
                row.get("quota_collector_id"),
            );
            QuotaPoint {
                provider,
                account,
                window: row.get("window_name"),
                limit: row.get("limiter"),
                time_ms: row.get("time_ms"),
                reset_ms: row.get("resets_at_ms"),
                used: row.get("used_percent"),
            }
        })
        .fetch_all(&mut *db)
        .await?;

    let candidates = sqlx::query(dashboard_sql!("quota-estimates.sql"))
        .fetch_all(&mut *db)
        .await?;
    let estimates = estimate_quota(&candidates);

    Ok(Dashboard {
        chats,
        days,
        activity,
        quota,
        estimates,
        collectors,
    })
}

/// Splits each account increase by observed API-cost growth and rolls shares into UTC hours.
fn estimate_quota(rows: &[SqliteRow]) -> Vec<QuotaEstimate> {
    let mut hourly = std::collections::BTreeMap::new();
    let intervals = rows.chunk_by(|left, right| {
        left.get::<i64, _>("t") == right.get::<i64, _>("t")
            && ["provider", "account_key", "limiter", "window_name"]
                .iter()
                .all(|&column| left.get::<&str, _>(column) == right.get::<&str, _>(column))
    });
    for candidates in intervals {
        let sample = &candidates[0];
        let provider: String = sample.get("provider");
        let account = quota_account_label(
            &provider,
            sample.get("account_id"),
            sample.get("provider_account_id"),
            sample.get("quota_collector_id"),
        );
        let limiter: String = sample.get("limiter");
        let window: String = sample.get("window_name");
        let hour_ms = sample.get::<i64, _>("t").div_euclid(3_600_000) * 3_600_000;
        let points: f64 = sample.get("points");

        let mut record = |chat: Option<ChatId>, share: f64| {
            let key = (
                provider.clone(),
                account.clone(),
                limiter.clone(),
                window.clone(),
                hour_ms,
                chat,
            );
            *hourly.entry(key).or_insert(0.0) += share;
        };
        if candidates.iter().any(|row| !row.get::<bool, _>("eligible")) {
            record(None, points);
        } else if candidates.len() == 1 {
            record(Some(chat_id(sample)), points);
        } else {
            let costs: Option<Vec<f64>> = candidates
                .iter()
                .map(|row| row.get::<Option<f64>, _>("cost"))
                .collect();
            let Some(costs) = costs else {
                record(None, points);
                continue;
            };
            let total: f64 = costs.iter().sum();
            if !total.is_finite() || total <= 0.0 {
                record(None, points);
                continue;
            }
            for (candidate, cost) in candidates.iter().zip(costs) {
                record(Some(chat_id(candidate)), points * (cost / total));
            }
        }
    }
    hourly
        .into_iter()
        .map(
            |((provider, account, limit, window, hour_ms, chat), points)| QuotaEstimate {
                provider,
                account,
                limit,
                window,
                hour_ms,
                chat,
                points,
            },
        )
        .collect()
}

/// Formats the account or quota-group label shared by quota cards and per-chat estimates.
fn quota_account_label(
    provider: &str,
    account_id: Option<i64>,
    provider_account_id: Option<&str>,
    collector_id: Option<&str>,
) -> String {
    if provider.eq_ignore_ascii_case("antigravity")
        && let Some(group_id) = provider_account_id
    {
        return match group_id.to_ascii_lowercase().as_str() {
            "gemini-models" => "Gemini Models".to_owned(),
            "claude-and-gpt-models" => "Claude and GPT models".to_owned(),
            _ => group_id.to_owned(),
        };
    }
    match account_id {
        Some(id) => format!("Account {id}"),
        None => format!("Collector {}", collector_id.unwrap_or_default()),
    }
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
