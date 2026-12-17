use super::{
    TimeRange, add_tokens, compact, format_usd, format_usd_exact, token_split_text, trend_chart,
};
use crate::TrendPoint;
use chrono::{DateTime, Local, TimeZone, Utc};
use slint::SharedString;
use token_tracker_protocol::Tokens;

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

/// Returns `(bucket_size_ms, bucket_count, cutoff_ms)` for a 24h, 7d, or 30d time-series chart.
pub(super) fn time_bucket_spec(range: TimeRange, now: DateTime<Utc>) -> (i64, usize, i64) {
    const HOUR_MS: i64 = 3_600_000;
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
