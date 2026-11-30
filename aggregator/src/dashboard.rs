use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use sqlx::SqlitePool;
use token_tracker_protocol::dashboard::{Dashboard, QuotaPoint};
use tracing::error;

use crate::{
    database::dashboard::{self, QuotaSample, Snapshot, SnapshotData, SnapshotError},
    pricing::PriceCatalog,
    quota,
};

/// Returns a consistent snapshot of usage for the native dashboard.
pub async fn get(
    State(pool): State<SqlitePool>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let cached_revision = parse_etag_revision(&headers);
    let snapshot = dashboard::load_snapshot(&pool, cached_revision)
        .await
        .map_err(|error| match error {
            SnapshotError::Unavailable(err) => {
                error!(error = %err, "dashboard transaction failed");
                StatusCode::SERVICE_UNAVAILABLE
            }
            SnapshotError::Query(err) => {
                error!(error = %err, "dashboard query failed");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        })?;

    match snapshot {
        Snapshot::NotModified => Ok(StatusCode::NOT_MODIFIED.into_response()),
        Snapshot::Data(data) => {
            let etag = format!("\"{}\"", data.revision);
            let payload = build_dashboard(*data, current_time_ms());
            Ok(([(header::ETAG, etag)], Json(payload)).into_response())
        }
    }
}

/// Extracts the quoted integer revision from an `If-None-Match` request header when present.
fn parse_etag_revision(headers: &HeaderMap) -> Option<i64> {
    headers
        .get(header::IF_NONE_MATCH)?
        .to_str()
        .ok()?
        .strip_prefix('"')?
        .strip_suffix('"')?
        .parse()
        .ok()
}

/// Returns the current UTC timestamp in Unix milliseconds.
fn current_time_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// Formats raw snapshot rows into the public dashboard payload, applying centralized API pricing.
fn build_dashboard(mut data: SnapshotData, now_ms: i64) -> Dashboard {
    let catalog = PriceCatalog::from_rows(data.prices);
    for chat in &mut data.chats {
        if let Some(cost) =
            catalog.calculate_cost(&chat.model, chat.provider.as_deref(), chat.tokens)
        {
            chat.usd = Some(cost);
        }
    }
    for delta in &mut data.chat_deltas {
        if let Some(tokens) = delta.token_deltas
            && let Some(cost) =
                catalog.calculate_cost(&delta.model, delta.model_provider.as_deref(), tokens)
        {
            delta.cost_delta = Some(cost);
        }
    }

    let quota_points = data.quota.into_iter().map(format_quota_point).collect();
    let analysis = quota::analyze(
        &data.quota_history,
        &data.collector_accounts,
        &data.chat_deltas,
        now_ms,
    );

    Dashboard {
        chats: data.chats,
        days: data.days,
        activity: data.activity,
        quota: quota_points,
        estimates: analysis.estimates,
        subscription_values: analysis.subscription_values,
        collectors: data.collectors,
    }
}

/// Converts one database quota sample into a labeled dashboard point.
fn format_quota_point(sample: QuotaSample) -> QuotaPoint {
    let account = quota::account_label(
        &sample.provider,
        sample.account_id,
        sample.provider_account_id.as_deref(),
        sample.quota_collector_id.as_deref(),
    );
    QuotaPoint {
        provider: sample.provider,
        account,
        window: sample.window,
        limit: sample.limit,
        time_ms: sample.time_ms,
        reset_ms: sample.reset_ms,
        used: sample.used,
    }
}
