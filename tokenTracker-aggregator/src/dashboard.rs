use std::collections::{BTreeMap, HashMap};

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use token_tracker_protocol::{
    DAY_MS, HOUR_MS, RESET_JITTER_MS,
    dashboard::{ChatActivity, CollectorStatus, DailyModel, Dashboard, QuotaPoint},
};
use tracing::error;

use crate::{
    database::dashboard::{
        self, CollectorStatusRow, QuotaHistoryRow, QuotaSample, Snapshot, SnapshotData,
        SnapshotError,
    },
    pricing::PriceCatalog,
    quota,
    routes::AppState,
};

/// Maximum age since a collector's last heartbeat or event before it is marked offline.
const COLLECTOR_ONLINE_WINDOW_MS: i64 = 180_000;

/// Returns a consistent snapshot of usage for the native dashboard.
pub async fn get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let now_ms = crate::current_time_ms();
    let seen = state.collector_seen_snapshot();
    let live = state.live_activities_snapshot(now_ms);
    let raw_state_tag = format!(
        "{}|{}",
        online_fingerprint(&seen, now_ms),
        live_fingerprint(&live),
    );
    let state_tag = format!("{:016x}", fnv1a64(&raw_state_tag));
    let cached_revision = parse_etag_revision(&headers, &state_tag);

    let snapshot = dashboard::load_snapshot(&state.pool, cached_revision)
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
            let etag = format!("\"{}-{}\"", data.revision, state_tag);
            let payload = build_dashboard(*data, &seen, &live, now_ms);
            Ok(([(header::ETAG, etag)], Json(payload)).into_response())
        }
    }
}

/// Builds a deterministic tag of currently online collector IDs so status flips bust ETag caches.
fn online_fingerprint(seen: &HashMap<String, i64>, now_ms: i64) -> String {
    let mut online: Vec<&str> = seen
        .iter()
        .filter(|(_, ts)| **ts > 0 && now_ms.saturating_sub(**ts) <= COLLECTOR_ONLINE_WINDOW_MS)
        .map(|(id, _)| id.as_str())
        .collect();
    online.sort_unstable();
    online.join(",")
}

/// Builds a deterministic tag of active live chat statuses so activity changes and TTL expirations bust ETags.
fn live_fingerprint(live: &HashMap<(String, String, String), (String, i64)>) -> String {
    let mut entries: Vec<String> = live
        .iter()
        .map(|((collector, client, session), (status, ts))| {
            format!("{collector}:{client}:{session}:{status}:{ts}")
        })
        .collect();
    entries.sort_unstable();
    entries.join(";")
}

/// Computes a deterministic 64-bit FNV-1a hash so HTTP ETag headers stay compact and ASCII-safe.
fn fnv1a64(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Extracts the integer revision from an `If-None-Match` header only when the state tag still matches.
fn parse_etag_revision(headers: &HeaderMap, expected_state_tag: &str) -> Option<i64> {
    let raw = headers
        .get(header::IF_NONE_MATCH)?
        .to_str()
        .ok()?
        .strip_prefix('"')?
        .strip_suffix('"')?;
    let (rev, tag) = raw.split_once('-')?;
    if tag != expected_state_tag {
        return None;
    }
    rev.parse().ok()
}

/// Formats raw snapshot rows into the public dashboard payload, applying centralized API pricing and live activity.
fn build_dashboard(
    mut data: SnapshotData,
    seen: &HashMap<String, i64>,
    live: &HashMap<(String, String, String), (String, i64)>,
    now_ms: i64,
) -> Dashboard {
    let catalog = PriceCatalog::from_rows(data.prices);
    for chat in &mut data.chats {
        if let Some(session) = chat.chat.session.as_deref()
            && let Some((status, updated_at_ms)) = live.get(&(
                chat.chat.collector.clone(),
                chat.chat.client.to_ascii_lowercase(),
                session.to_owned(),
            ))
        {
            chat.activity = Some(status.clone());
            chat.last_active_at_ms = chat.last_active_at_ms.max(*updated_at_ms);
        }
        if let Some(cost) =
            catalog.calculate_cost(&chat.model, chat.provider.as_deref(), chat.tokens)
        {
            chat.usd = Some(cost);
        }
    }
    let days = data
        .days
        .into_iter()
        .map(|day| {
            let usd = catalog.calculate_cost(&day.model, day.provider.as_deref(), day.tokens);
            DailyModel {
                date: day.date,
                client: (!day.client.is_empty()).then_some(day.client),
                model: day.model,
                provider: day.provider,
                tokens: day.tokens,
                usd,
            }
        })
        .collect();

    let activity = data
        .activity
        .into_iter()
        .map(|act| {
            let usd = catalog.calculate_cost(&act.model, act.provider.as_deref(), act.tokens);
            ChatActivity {
                chat: act.chat,
                model: act.model,
                hour_ms: act.hour_ms,
                tokens: act.tokens,
                usd,
            }
        })
        .collect();

    for delta in &mut data.chat_deltas {
        if let Some(tokens) = delta.token_deltas
            && let Some(cost) =
                catalog.calculate_cost(&delta.model, delta.model_provider.as_deref(), tokens)
        {
            delta.cost_delta = Some(cost);
        }
    }

    let quota_points = summarize_quota_history(&data.quota_history, data.quota, now_ms);
    let analysis = quota::analyze(
        &data.quota_history,
        &data.collector_accounts,
        &data.chat_deltas,
        now_ms,
    );
    let collector_statuses = merge_collector_statuses(data.collector_statuses, seen, now_ms);

    Dashboard {
        chats: data.chats,
        days,
        activity,
        quota: quota_points,
        estimates: analysis.estimates,
        subscription_values: analysis.subscription_values,
        collectors: data.collectors.max(collector_statuses.len() as i64),
        collector_statuses,
    }
}

/// Merges persisted collector summaries with live in-memory heartbeats to compute online status.
fn merge_collector_statuses(
    persisted: Vec<CollectorStatusRow>,
    seen: &HashMap<String, i64>,
    now_ms: i64,
) -> Vec<CollectorStatus> {
    let mut merged: BTreeMap<String, (i64, i64)> = persisted
        .into_iter()
        .map(|row| (row.collector_id, (row.last_event_ms, row.chats)))
        .collect();

    for (id, heartbeat_ms) in seen {
        merged
            .entry(id.clone())
            .and_modify(|(last_ms, _)| *last_ms = (*last_ms).max(*heartbeat_ms))
            .or_insert((*heartbeat_ms, 0));
    }

    merged
        .into_iter()
        .map(|(collector_id, (last_seen_at_ms, chats))| CollectorStatus {
            collector_id,
            last_seen_at_ms,
            online: last_seen_at_ms > 0
                && now_ms.saturating_sub(last_seen_at_ms) <= COLLECTOR_ONLINE_WINDOW_MS,
            chats,
        })
        .collect()
}

/// Aggregates raw quota history into compact time buckets with reset-aware burn deltas.
fn summarize_quota_history(
    history: &[QuotaHistoryRow],
    fallback_samples: Vec<QuotaSample>,
    now_ms: i64,
) -> Vec<QuotaPoint> {
    const QUARTER_HOUR_MS: i64 = 900_000;

    type SeriesKey = (String, String, String, String);
    let mut series: BTreeMap<SeriesKey, Vec<&QuotaHistoryRow>> = BTreeMap::new();
    for row in history {
        let account = quota::account_label(
            &row.provider,
            row.account_id,
            row.provider_account_id.as_deref(),
            row.account_id
                .is_none()
                .then_some(row.collector_id.as_str()),
        );
        series
            .entry((
                row.provider.clone(),
                account,
                row.window_name.clone(),
                row.limiter.clone(),
            ))
            .or_default()
            .push(row);
    }

    let recent_cutoff = now_ms - DAY_MS;
    let mut points = Vec::new();
    let mut seen_keys = std::collections::HashSet::with_capacity(series.len());

    for ((provider, account, window, limit), mut rows) in series {
        seen_keys.insert((
            provider.clone(),
            account.clone(),
            window.clone(),
            limit.clone(),
        ));
        rows.sort_by_key(|r| r.time_ms);

        // Keep the last reading for duplicate timestamps before computing step deltas.
        let mut deduped: Vec<&QuotaHistoryRow> = Vec::with_capacity(rows.len());
        for row in rows {
            if let Some(last) = deduped.last_mut()
                && last.time_ms == row.time_ms
            {
                *last = row;
            } else {
                deduped.push(row);
            }
        }

        struct BucketAcc {
            burn: f64,
            latest_time_ms: i64,
            reset_ms: Option<i64>,
            used: f64,
        }

        // Bucket key is (bucket_size_ms, bucket_start_ms) so 15m and 1h boundaries never collide.
        let mut buckets: BTreeMap<(i64, i64), BucketAcc> = BTreeMap::new();
        for (idx, row) in deduped.iter().enumerate() {
            let step_burn = if idx == 0 {
                0.0
            } else {
                let prev = deduped[idx - 1];
                let reset_advanced = match (prev.resets_at_ms, row.resets_at_ms) {
                    (Some(prev_reset), Some(curr_reset)) => {
                        curr_reset > prev_reset + RESET_JITTER_MS
                    }
                    _ => false,
                };
                if reset_advanced || row.used_percent + 5.0 < prev.used_percent {
                    row.used_percent.max(0.0)
                } else {
                    (row.used_percent - prev.used_percent).max(0.0)
                }
            };

            let bucket_ms = if row.time_ms >= recent_cutoff {
                QUARTER_HOUR_MS
            } else {
                HOUR_MS
            };
            let bucket_start = row.time_ms.div_euclid(bucket_ms) * bucket_ms;
            let entry = buckets
                .entry((bucket_ms, bucket_start))
                .or_insert(BucketAcc {
                    burn: 0.0,
                    latest_time_ms: row.time_ms,
                    reset_ms: row.resets_at_ms,
                    used: row.used_percent,
                });
            entry.burn += step_burn;
            if row.time_ms >= entry.latest_time_ms {
                entry.latest_time_ms = row.time_ms;
                entry.reset_ms = row.resets_at_ms;
                entry.used = row.used_percent;
            }
        }

        for (_, acc) in buckets {
            points.push(QuotaPoint {
                provider: provider.clone(),
                account: account.clone(),
                window: window.clone(),
                limit: limit.clone(),
                time_ms: acc.latest_time_ms,
                reset_ms: acc.reset_ms,
                used: acc.used,
                burn: Some(acc.burn),
            });
        }
    }

    for sample in fallback_samples {
        let pt = format_quota_point(sample);
        let key = (
            pt.provider.clone(),
            pt.account.clone(),
            pt.window.clone(),
            pt.limit.clone(),
        );
        if !seen_keys.contains(&key) {
            points.push(pt);
        }
    }

    points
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
        burn: None,
    }
}
