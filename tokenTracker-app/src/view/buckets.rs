use super::{
    ACTIVE_CHAT_WINDOW_MS, TimeRange, add_tokens, compact, format_usd, format_usd_exact,
    token_split_text, trend_chart,
};
use crate::{AppWindow, ModelShareRow, TrendPoint};
use chrono::{DateTime, Local, TimeZone, Utc};
use slint::{ComponentHandle, SharedString};
use std::collections::{BTreeMap, HashMap};
use token_tracker_protocol::{
    HOUR_MS, Tokens,
    dashboard::{ChatId, ChatModel, Dashboard},
};

/// Aggregated bucket used to build daily or hourly chart points and KPI sparklines.
#[derive(Default, Clone, Copy)]
pub(super) struct BucketTotals {
    pub(super) tokens: Tokens,
    pub(super) usd: f64,
    pub(super) has_usd: bool,
}

impl BucketTotals {
    /// Accumulates token counts and optional USD cost into this bucket.
    pub(super) fn add(&mut self, tokens: Tokens, usd: Option<f64>) {
        self.tokens = add_tokens(self.tokens, tokens);
        if let Some(cost) = usd {
            self.usd += cost;
            self.has_usd = true;
        }
    }
}

/// One labeled time bucket in a Usage Trend series before axis normalization.
pub(super) struct TrendBucket {
    pub(super) label: String,
    pub(super) full_date: String,
    pub(super) totals: BucketTotals,
}

/// Aggregated per-chat summary shared across Overview (Current Activity / Recent Chats) and Chats.
pub(super) struct ChatSummary<'a> {
    pub(super) id: &'a ChatId,
    pub(super) title: Option<&'a str>,
    pub(super) rows: Vec<&'a ChatModel>,
    pub(super) models_joined: String,
    pub(super) last_active_ms: i64,
    pub(super) tokens: Tokens,
    pub(super) usd: Option<f64>,
    pub(super) messages: i64,
    pub(super) activity: Option<&'a str>,
    pub(super) is_live: bool,
}

/// Groups per-model chat rows by `ChatId` and computes live activity flags, titles, and totals.
pub(super) fn build_chat_summaries(data: &Dashboard, now: DateTime<Utc>) -> Vec<ChatSummary<'_>> {
    let now_ms = now.timestamp_millis();
    let mut grouped: BTreeMap<&ChatId, Vec<&ChatModel>> = BTreeMap::new();
    for row in &data.chats {
        grouped.entry(&row.chat).or_default().push(row);
    }

    let mut activity_last: BTreeMap<&ChatId, i64> = BTreeMap::new();
    for act in &data.activity {
        activity_last
            .entry(&act.chat)
            .and_modify(|ts| *ts = (*ts).max(act.hour_ms))
            .or_insert(act.hour_ms);
    }

    grouped
        .into_iter()
        .map(|(id, rows)| {
            let mut last_active_ms = activity_last.get(id).copied().unwrap_or(0);
            let mut tokens = Tokens::default();
            let mut usd_sum = 0.0;
            let mut has_usd = false;
            let mut messages = 0;
            let mut model_names: Vec<&str> = Vec::new();
            let mut latest_activity: Option<(i64, &str)> = None;
            let mut latest_title: Option<(i64, &str)> = None;
            for row in &rows {
                last_active_ms = last_active_ms.max(row.last_active_at_ms);
                tokens = add_tokens(tokens, row.tokens);
                if let Some(cost) = row.usd {
                    usd_sum += cost;
                    has_usd = true;
                }
                messages += row.messages;
                if !model_names.contains(&row.model.as_str()) {
                    model_names.push(row.model.as_str());
                }
                if let Some(act) = row.activity.as_deref()
                    && latest_activity.is_none_or(|(prev_ts, _)| row.last_active_at_ms >= prev_ts)
                {
                    latest_activity = Some((row.last_active_at_ms, act));
                }
                if let Some(title) = row.title.as_deref()
                    && latest_title.is_none_or(|(prev_ts, _)| row.last_active_at_ms >= prev_ts)
                {
                    latest_title = Some((row.last_active_at_ms, title));
                }
            }
            let is_live = last_active_ms > 0
                && now_ms.saturating_sub(last_active_ms) <= ACTIVE_CHAT_WINDOW_MS;
            ChatSummary {
                id,
                title: latest_title.map(|(_, title)| title),
                rows,
                models_joined: model_names.join(", "),
                last_active_ms,
                tokens,
                usd: has_usd.then_some(usd_sum),
                messages,
                activity: latest_activity.map(|(_, status)| status),
                is_live,
            }
        })
        .collect()
}

/// Converts per-model bucket totals into the top `limit` sorted horizontal share rows.
pub(super) fn build_model_share_rows(
    models: HashMap<String, BucketTotals>,
    limit: usize,
) -> Vec<ModelShareRow> {
    let mut rows: Vec<(String, Tokens, Option<f64>)> = models
        .into_iter()
        .map(|(name, b)| (name, b.tokens, b.has_usd.then_some(b.usd)))
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.1.total()));
    let max_tok = rows.first().map(|m| m.1.total().max(1)).unwrap_or(1) as f32;

    rows.into_iter()
        .take(limit)
        .map(|(name, tokens, usd)| ModelShareRow {
            name: name.into(),
            provider: "".into(),
            tokens_text: compact(tokens.total()).into(),
            usd_text: format_usd(usd).into(),
            share: (tokens.total() as f32 / max_tok).clamp(0.0, 1.0),
        })
        .collect()
}

/// Computes `(phys_w, phys_h, dpr)` for rasterizing a chart widget at the window's scale factor.
pub(super) fn physical_chart_size(window: &AppWindow, logical: (u32, u32)) -> (u32, u32, f32) {
    let dpr = window.window().scale_factor().max(1.0);
    let phys_w = (logical.0 as f32 * dpr).round() as u32;
    let phys_h = (logical.1 as f32 * dpr).round() as u32;
    (phys_w, phys_h, dpr)
}

/// Initializes 24 consecutive UTC hourly buckets ending at the current hour and returns `(start_hour, map)`.
pub(super) fn init_24h_buckets(now: DateTime<Utc>) -> (i64, BTreeMap<i64, BucketTotals>) {
    let current_hour = now.timestamp_millis().div_euclid(HOUR_MS) * HOUR_MS;
    let start_hour = current_hour - 23 * HOUR_MS;
    let mut hourly = BTreeMap::new();
    for i in 0..24 {
        hourly.insert(start_hour + i * HOUR_MS, BucketTotals::default());
    }
    (start_hour, hourly)
}

/// Converts a 24-hour bucket map into labeled `TrendBucket` entries in local time.
pub(super) fn hourly_buckets_to_series(hourly: BTreeMap<i64, BucketTotals>) -> Vec<TrendBucket> {
    hourly
        .into_iter()
        .enumerate()
        .map(|(idx, (hour_ms, totals))| {
            let local_dt = Utc
                .timestamp_millis_opt(hour_ms)
                .single()
                .map(|dt| dt.with_timezone(&Local));
            let label = if idx % 4 == 0 || idx == 23 {
                local_dt
                    .map(|dt| dt.format("%H:00").to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let full_date = local_dt
                .map(|dt| dt.format("%b %d %H:00").to_string())
                .unwrap_or_default();
            TrendBucket {
                label,
                full_date,
                totals,
            }
        })
        .collect()
}

/// Returns `(bucket_size_ms, bucket_count, cutoff_ms)` for a 24h, 7d, or 30d time-series chart.
pub(super) fn time_bucket_spec(range: TimeRange, now: DateTime<Utc>) -> (i64, usize, i64) {
    let now_ms = now.timestamp_millis();
    match range {
        TimeRange::Day => (HOUR_MS, 24, now_ms - 24 * HOUR_MS),
        TimeRange::Week => (6 * HOUR_MS, 28, now_ms - 7 * 24 * HOUR_MS),
        TimeRange::Month | TimeRange::All => (24 * HOUR_MS, 30, now_ms - 30 * 24 * HOUR_MS),
    }
}

/// Formats sparse X-axis tick labels and full hover timestamps for one time-series chart bucket.
pub(super) fn format_bucket_labels(
    bucket_ms: i64,
    range: TimeRange,
    idx: usize,
    count: usize,
    stride: usize,
) -> (String, String) {
    let local_dt = Utc
        .timestamp_millis_opt(bucket_ms)
        .single()
        .map(|dt| dt.with_timezone(&Local));
    let show_tick = idx.is_multiple_of(stride) || idx == count - 1;
    let label = match (local_dt, show_tick, range) {
        (Some(dt), true, TimeRange::Day) => dt.format("%H:00").to_string(),
        (Some(dt), true, _) => dt.format("%b %d").to_string(),
        _ => String::new(),
    };
    let full_date = match (local_dt, range) {
        (Some(dt), TimeRange::Day | TimeRange::Week) => dt.format("%b %d %H:00").to_string(),
        (Some(dt), _) => dt.format("%b %d").to_string(),
        (None, _) => String::new(),
    };
    (label, full_date)
}

/// Builds the rasterized line/area chart image, normalized Slint points, and Y-axis tick labels.
pub(super) fn build_trend_chart(
    series: &[TrendBucket],
    show_usd: bool,
    theme_mode: i32,
    phys_w: u32,
    phys_h: u32,
    dpr: f32,
) -> (slint::Image, Vec<TrendPoint>, Vec<SharedString>) {
    let values: Vec<f64> = series
        .iter()
        .map(|entry| {
            if show_usd {
                if entry.totals.has_usd {
                    entry.totals.usd.max(0.0)
                } else {
                    0.0
                }
            } else {
                entry.totals.tokens.total().max(0) as f64
            }
        })
        .collect();

    let raw_max = values.iter().copied().fold(0.0_f64, f64::max);
    let y_max = trend_chart::nice_ceiling(raw_max, show_usd);
    let y_ticks = trend_chart::y_axis_ticks(y_max, show_usd)
        .into_iter()
        .map(SharedString::from)
        .collect();

    let peak_index = values
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
        .and_then(|(idx, &v)| (v > 0.0).then_some(idx));
    let latest_nonzero = values.iter().rposition(|&v| v > 0.0);

    let count = series.len();
    let mut coords = Vec::with_capacity(count);
    let mut points = Vec::with_capacity(count);

    for (idx, (entry, &val)) in series.iter().zip(values.iter()).enumerate() {
        let (x_frac, y_frac) = trend_chart::point_coords(idx, count, val, y_max);
        coords.push((x_frac, y_frac));

        let value_label = if show_usd {
            if entry.totals.has_usd {
                format_usd_exact(entry.totals.usd)
            } else {
                "$0.00".into()
            }
        } else {
            compact(entry.totals.tokens.total())
        };

        let show_value = if count <= 10 {
            val > 0.0
        } else {
            peak_index == Some(idx)
                || (latest_nonzero == Some(idx)
                    && peak_index.is_none_or(|peak| peak.abs_diff(idx) >= 3))
        };

        points.push(TrendPoint {
            label: entry.label.clone().into(),
            full_date: entry.full_date.clone().into(),
            value_label: value_label.into(),
            total_text: compact(entry.totals.tokens.total()).into(),
            usd_text: format_usd(entry.totals.has_usd.then_some(entry.totals.usd)).into(),
            detail_text: token_split_text(entry.totals.tokens).into(),
            x_frac,
            y_frac,
            show_value,
        });
    }

    let image = trend_chart::render_trend_image(&coords, theme_mode, show_usd, phys_w, phys_h, dpr);
    (image, points, y_ticks)
}
