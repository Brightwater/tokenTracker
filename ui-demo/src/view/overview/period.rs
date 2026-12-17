use super::super::{
    State, TimeRange,
    buckets::{BucketTotals, TrendBucket},
};
use chrono::{DateTime, Duration, Local, NaiveDate, TimeZone, Utc};
use std::collections::{BTreeMap, HashMap};
use token_tracker_protocol::Tokens;

/// Aggregated Overview totals, chart buckets, and per-model breakdown for one selected time range.
pub(super) struct PeriodSummary {
    pub(super) tokens: Tokens,
    pub(super) series: Vec<TrendBucket>,
    pub(super) models: HashMap<String, BucketTotals>,
}

impl State {
    /// Combines completed daily rows with live today activity into a per-date bucket map.
    pub(super) fn build_daily_map(&self, today: NaiveDate) -> BTreeMap<NaiveDate, BucketTotals> {
        let mut by_day: BTreeMap<NaiveDate, BucketTotals> = BTreeMap::new();
        for row in &self.data.days {
            if let Ok(date) = NaiveDate::parse_from_str(&row.date, "%Y-%m-%d") {
                by_day.entry(date).or_default().add(row.tokens, row.usd);
            }
        }

        // Overlay live activity for today when today is not yet present in completed daily rows.
        if !by_day.contains_key(&today) {
            for act in &self.data.activity {
                let Some(dt) = Utc.timestamp_millis_opt(act.hour_ms).single() else {
                    continue;
                };
                if dt.with_timezone(&Local).date_naive() == today {
                    by_day.entry(today).or_default().add(act.tokens, act.usd);
                }
            }
        }

        by_day
    }

    /// Computes Overview totals, trend series, and model shares for the active `TimeRange`.
    pub(super) fn compute_period_summary(
        &self,
        now: DateTime<Utc>,
        today: NaiveDate,
        daily_map: &BTreeMap<NaiveDate, BucketTotals>,
    ) -> PeriodSummary {
        match self.range {
            TimeRange::Day => self.compute_day_overview(now),
            TimeRange::Week => self.compute_days_overview(today, 7, daily_map),
            TimeRange::Month => self.compute_days_overview(today, 30, daily_map),
            TimeRange::All => self.compute_all_time_overview(today, daily_map),
        }
    }

    /// Computes 24-hour overview metrics and hourly buckets from `Dashboard.activity`.
    fn compute_day_overview(&self, now: DateTime<Utc>) -> PeriodSummary {
        let current_hour = now.timestamp_millis().div_euclid(3_600_000) * 3_600_000;
        let start_hour = current_hour - 23 * 3_600_000;
        let mut hourly: BTreeMap<i64, BucketTotals> = BTreeMap::new();
        for i in 0..24 {
            hourly.insert(start_hour + i * 3_600_000, BucketTotals::default());
        }

        let mut total = BucketTotals::default();
        let mut models: HashMap<String, BucketTotals> = HashMap::new();

        for act in &self.data.activity {
            if act.hour_ms < start_hour {
                continue;
            }
            total.add(act.tokens, act.usd);
            if let Some(bucket) = hourly.get_mut(&act.hour_ms) {
                bucket.add(act.tokens, act.usd);
            }
            models
                .entry(act.model.clone())
                .or_default()
                .add(act.tokens, act.usd);
        }

        let series = hourly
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
            .collect();

        PeriodSummary {
            tokens: total.tokens,
            series,
            models,
        }
    }

    /// Computes multi-day (7D or 30D) overview metrics, daily buckets, and model shares.
    fn compute_days_overview(
        &self,
        today: NaiveDate,
        num_days: i64,
        daily_map: &BTreeMap<NaiveDate, BucketTotals>,
    ) -> PeriodSummary {
        let start_date = today - Duration::days(num_days - 1);
        let mut total = BucketTotals::default();
        let mut series: Vec<(NaiveDate, BucketTotals)> = Vec::with_capacity(num_days as usize);

        for offset in 0..num_days {
            let date = start_date + Duration::days(offset);
            let bucket = daily_map.get(&date).copied().unwrap_or_default();
            total.add(bucket.tokens, bucket.has_usd.then_some(bucket.usd));
            series.push((date, bucket));
        }

        let mut models: HashMap<String, BucketTotals> = HashMap::new();
        for row in &self.data.days {
            if let Ok(date) = NaiveDate::parse_from_str(&row.date, "%Y-%m-%d")
                && date >= start_date
            {
                models
                    .entry(row.model.clone())
                    .or_default()
                    .add(row.tokens, row.usd);
            }
        }
        // Include live today activity in model breakdown if today is not yet in `days`.
        let today_str = today.format("%Y-%m-%d").to_string();
        if !self.data.days.iter().any(|d| d.date == today_str) {
            for act in &self.data.activity {
                if let Some(dt) = Utc.timestamp_millis_opt(act.hour_ms).single()
                    && dt.with_timezone(&Local).date_naive() == today
                {
                    models
                        .entry(act.model.clone())
                        .or_default()
                        .add(act.tokens, act.usd);
                }
            }
        }

        let series = series
            .into_iter()
            .enumerate()
            .map(|(idx, (date, totals))| {
                let label = if num_days <= 7 {
                    date.format("%a %d").to_string()
                } else if idx % 5 == 0 || idx == (num_days as usize - 1) {
                    date.format("%m/%d").to_string()
                } else {
                    String::new()
                };
                let full_date = date.format("%a, %b %d").to_string();
                TrendBucket {
                    label,
                    full_date,
                    totals,
                }
            })
            .collect();

        PeriodSummary {
            tokens: total.tokens,
            series,
            models,
        }
    }

    /// Computes all-time KPI totals from `Dashboard.chats` and plots up to 1 year of daily or weekly history.
    fn compute_all_time_overview(
        &self,
        today: NaiveDate,
        daily_map: &BTreeMap<NaiveDate, BucketTotals>,
    ) -> PeriodSummary {
        let series = build_all_time_series(today, daily_map);
        let mut total = BucketTotals::default();
        let mut models: HashMap<String, BucketTotals> = HashMap::new();

        for chat in &self.data.chats {
            total.add(chat.tokens, chat.usd);
            models
                .entry(chat.model.clone())
                .or_default()
                .add(chat.tokens, chat.usd);
        }

        PeriodSummary {
            tokens: total.tokens,
            series,
            models,
        }
    }
}

/// Builds the All-Time chart series from the earliest available day through `today`, rolling up into weekly buckets past 45 days.
fn build_all_time_series(
    today: NaiveDate,
    daily_map: &BTreeMap<NaiveDate, BucketTotals>,
) -> Vec<TrendBucket> {
    let earliest = daily_map
        .keys()
        .next()
        .copied()
        .unwrap_or_else(|| today - Duration::days(29))
        .min(today);
    let span_days = (today - earliest).num_days() + 1;

    if span_days <= 45 {
        let count = span_days as usize;
        let stride = (count / 6).max(1);
        return (0..span_days)
            .enumerate()
            .map(|(idx, offset)| {
                let date = earliest + Duration::days(offset);
                let totals = daily_map.get(&date).copied().unwrap_or_default();
                let label = if count <= 7 {
                    date.format("%a %d").to_string()
                } else if idx % stride == 0 || idx == count - 1 {
                    date.format("%b %d").to_string()
                } else {
                    String::new()
                };
                TrendBucket {
                    label,
                    full_date: date.format("%a, %b %d").to_string(),
                    totals,
                }
            })
            .collect();
    }

    // Group into 7-day buckets aligned to end on `today` so up to 1 year renders as <= 53 smooth points.
    let weeks = ((span_days + 6) / 7) as usize;
    let first_start = today - Duration::days((weeks as i64) * 7 - 1);
    let stride = (weeks / 6).max(1);

    (0..weeks)
        .map(|idx| {
            let start = first_start + Duration::days((idx as i64) * 7);
            let end = (start + Duration::days(6)).min(today);
            let mut totals = BucketTotals::default();
            for (_, bucket) in daily_map.range(start..=end) {
                totals.add(bucket.tokens, bucket.has_usd.then_some(bucket.usd));
            }
            let label = if idx % stride == 0 || idx == weeks - 1 {
                start.format("%b %d").to_string()
            } else {
                String::new()
            };
            let full_date = format!("{} – {}", start.format("%b %d"), end.format("%b %d"));
            TrendBucket {
                label,
                full_date,
                totals,
            }
        })
        .collect()
}
