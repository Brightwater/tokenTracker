use super::{
    State, TimeRange, add_tokens, cache_rate_text, chat_name, compact, format_reset, format_usd,
    format_usd_exact, list, relative_time, token_split_text, trend_chart,
};
use crate::{DemoWindow, HeatmapCell, ModelShareRow, RecentChatRow, SparkBar, Theme, TrendPoint};
use chrono::{DateTime, Duration, Local, NaiveDate, TimeZone, Utc};
use slint::{ComponentHandle, SharedString};
use std::collections::{BTreeMap, HashMap};
use token_tracker_protocol::{Tokens, dashboard::ChatId};

/// Aggregated bucket used to build daily or hourly chart points and KPI sparklines.
#[derive(Default, Clone, Copy)]
struct BucketTotals {
    tokens: Tokens,
    usd: f64,
    has_usd: bool,
}

/// One labeled time bucket in the Usage Trend series before axis normalization.
struct TrendBucket {
    label: String,
    full_date: String,
    totals: BucketTotals,
}

/// Aggregated Overview totals, chart buckets, and per-model breakdown for one selected time range.
struct PeriodSummary {
    tokens: Tokens,
    usd: f64,
    has_usd: bool,
    series: Vec<TrendBucket>,
    models: HashMap<String, BucketTotals>,
}

impl BucketTotals {
    /// Accumulates token counts and optional USD cost into this bucket.
    fn add(&mut self, tokens: Tokens, usd: Option<f64>) {
        self.tokens = add_tokens(self.tokens, tokens);
        if let Some(cost) = usd {
            self.usd += cost;
            self.has_usd = true;
        }
    }
}

impl State {
    /// Populates all Overview KPIs, charts, heatmap, top models, and recent chats.
    pub(super) fn render_overview(&mut self, window: &DemoWindow, now: DateTime<Utc>) {
        window.set_ov_period_label(self.range.label().into());

        let today_local = now.with_timezone(&Local).date_naive();
        let daily_map = self.build_daily_map(today_local);
        let model_usd_rates = self.estimate_model_unit_rates();

        // Compute period totals and chart bars based on active time range.
        let summary = match self.range {
            TimeRange::Day => self.compute_day_overview(now, &model_usd_rates),
            TimeRange::Week => self.compute_days_overview(today_local, 7, &daily_map),
            TimeRange::Month => self.compute_days_overview(today_local, 30, &daily_map),
            TimeRange::All => self.compute_all_time_overview(today_local, &daily_map),
        };
        let period_tokens = summary.tokens;
        let period_usd = summary.usd;
        let period_has_usd = summary.has_usd;
        let series = summary.series;
        let model_totals = summary.models;

        // KPI 1: API Value + 7-day sparkline
        window.set_ov_api_value(
            if period_has_usd {
                format_usd_exact(period_usd)
            } else {
                "—".into()
            }
            .into(),
        );
        let divisor = match self.range {
            TimeRange::Day => 1.0,
            TimeRange::Week => 7.0,
            TimeRange::Month => 30.0,
            TimeRange::All => daily_map.len().max(1) as f64,
        };
        window.set_ov_api_subtitle(
            if period_has_usd {
                format!(
                    "Avg {}/day equivalent",
                    format_usd_exact(period_usd / divisor)
                )
            } else {
                "Waiting for priced usage".into()
            }
            .into(),
        );

        // KPI 2: Tokens + In/Out/Cached split
        window.set_ov_total_tokens(compact(period_tokens.total()).into());
        window.set_ov_token_breakdown(token_split_text(period_tokens).into());

        // 7-day sparklines for API value and tokens
        let (usd_spark, tok_spark) = build_sparklines(today_local, &daily_map);
        window.set_ov_usd_sparkline(list(usd_spark));
        window.set_ov_token_sparkline(list(tok_spark));

        // KPI 3: Top Subscription
        self.render_top_subscription_card(window, now);

        // KPI 4: Cache Efficiency
        let active_chat_count = self.count_active_chats(now);
        window.set_ov_cache_rate(cache_rate_text(period_tokens).into());
        window.set_ov_cache_subtitle(
            format!(
                "{} cached · {} active chats",
                compact(period_tokens.cache_read + period_tokens.cache_write),
                active_chat_count
            )
            .into(),
        );

        // Main Usage Trend line/area chart
        let theme_mode = window.global::<Theme>().get_mode();
        let dpr = window.window().scale_factor().max(1.0);
        let phys_w = (self.chart_logical_size.0 as f32 * dpr).round() as u32;
        let phys_h = (self.chart_logical_size.1 as f32 * dpr).round() as u32;
        let (trend_image, trend_points, trend_y_ticks) = build_trend_chart(
            &series,
            self.chart_show_usd,
            theme_mode,
            phys_w,
            phys_h,
            dpr,
        );
        window.set_ov_chart_show_usd(self.chart_show_usd);
        window.set_ov_trend_image(trend_image);
        window.set_ov_trend_points(list(trend_points));
        window.set_ov_trend_y_ticks(list(trend_y_ticks));

        // Top models horizontal bars
        window.set_ov_top_models(list(build_top_models(model_totals)));

        // 30-day activity heatmap
        window.set_ov_heatmap(list(build_heatmap(today_local, &daily_map)));

        // Top 5 most recently active chats
        let (recent_ids, recent_rows) = self.build_recent_chats(now);
        self.recent_chats = recent_ids;
        window.set_ov_recent_chats(list(recent_rows));
    }

    /// Combines completed daily rows with live today activity into a per-date bucket map.
    fn build_daily_map(&self, today: NaiveDate) -> BTreeMap<NaiveDate, BucketTotals> {
        let mut by_day: BTreeMap<NaiveDate, BucketTotals> = BTreeMap::new();
        for row in &self.data.days {
            if let Ok(date) = NaiveDate::parse_from_str(&row.date, "%Y-%m-%d") {
                by_day.entry(date).or_default().add(row.tokens, row.usd);
            }
        }

        // Add live activity for today if not already present in completed days.
        if !by_day.contains_key(&today) {
            let rates = self.estimate_model_unit_rates();
            for act in &self.data.activity {
                let Some(dt) = Utc.timestamp_millis_opt(act.hour_ms).single() else {
                    continue;
                };
                if dt.with_timezone(&Local).date_naive() == today {
                    let est_usd = rates
                        .get(&act.model)
                        .map(|rate| *rate * act.tokens.total() as f64);
                    by_day.entry(today).or_default().add(act.tokens, est_usd);
                }
            }
        }

        by_day
    }

    /// Derives an approximate USD-per-token rate per model from priced chat rows for live activity buckets.
    fn estimate_model_unit_rates(&self) -> HashMap<String, f64> {
        let mut acc: HashMap<String, (i64, f64)> = HashMap::new();
        for chat in &self.data.chats {
            let total = chat.tokens.total();
            if total > 0
                && let Some(usd) = chat.usd
            {
                let entry = acc.entry(chat.model.clone()).or_insert((0, 0.0));
                entry.0 += total;
                entry.1 += usd;
            }
        }
        acc.into_iter()
            .filter(|(_, (tok, _))| *tok > 0)
            .map(|(model, (tok, usd))| (model, usd / tok as f64))
            .collect()
    }

    /// Computes 24-hour overview metrics and hourly bars from `Dashboard.activity`.
    fn compute_day_overview(
        &self,
        now: DateTime<Utc>,
        rates: &HashMap<String, f64>,
    ) -> PeriodSummary {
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
            let est_usd = rates
                .get(&act.model)
                .map(|rate| *rate * act.tokens.total() as f64);
            total.add(act.tokens, est_usd);
            if let Some(bucket) = hourly.get_mut(&act.hour_ms) {
                bucket.add(act.tokens, est_usd);
            }
            models
                .entry(act.model.clone())
                .or_default()
                .add(act.tokens, est_usd);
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
            usd: total.usd,
            has_usd: total.has_usd,
            series,
            models,
        }
    }

    /// Computes multi-day (7D or 30D) overview metrics, daily stacked bars, and model shares.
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
        if !self
            .data
            .days
            .iter()
            .any(|d| d.date == today.format("%Y-%m-%d").to_string())
        {
            let rates = self.estimate_model_unit_rates();
            for act in &self.data.activity {
                if let Some(dt) = Utc.timestamp_millis_opt(act.hour_ms).single()
                    && dt.with_timezone(&Local).date_naive() == today
                {
                    let est_usd = rates
                        .get(&act.model)
                        .map(|rate| *rate * act.tokens.total() as f64);
                    models
                        .entry(act.model.clone())
                        .or_default()
                        .add(act.tokens, est_usd);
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
            usd: total.usd,
            has_usd: total.has_usd,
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
            usd: total.usd,
            has_usd: total.has_usd,
            series,
            models,
        }
    }

    /// Picks the most active subscription and populates the Top Subscription overview card.
    fn render_top_subscription_card(&self, window: &DemoWindow, now: DateTime<Utc>) {
        // Prefer the subscription value entry with highest observed USD (preferring weekly windows).
        let best_value = self.data.subscription_values.iter().max_by(|a, b| {
            let a_weekly = a.monthly_usd.is_some();
            let b_weekly = b.monthly_usd.is_some();
            a_weekly.cmp(&b_weekly).then_with(|| {
                a.observed_usd
                    .partial_cmp(&b.observed_usd)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        });

        // Also find the latest quota reading for that subscription (or overall highest used %).
        let latest_quota = |provider: &str, account: &str, win: &str| {
            self.data
                .quota
                .iter()
                .filter(|q| q.provider == provider && q.account == account && q.window == win)
                .max_by_key(|q| q.time_ms)
        };

        if let Some(val) = best_value {
            let quota_pt = latest_quota(&val.provider, &val.account, &val.window);
            let used_pct = quota_pt.map(|q| q.used).unwrap_or(0.0);
            let reset_str = format_reset(quota_pt.and_then(|q| q.reset_ms), now);

            let display_val = if let Some(monthly) = val.monthly_usd {
                format!("{}/mo", format_usd_exact(monthly))
            } else {
                format!("{}/win", format_usd_exact(val.full_window_usd))
            };

            window.set_ov_top_sub_name(format!("{} · {}", val.provider, val.account).into());
            window.set_ov_top_sub_value(display_val.into());
            window.set_ov_top_sub_subtitle(
                format!("{:.0}% {} · {}", used_pct, val.window, reset_str).into(),
            );
            window.set_ov_top_sub_progress((used_pct / 100.0) as f32);
            if val.warning.is_some() {
                window.set_ov_top_sub_badge("Low conf.".into());
                window.set_ov_top_sub_warn(true);
            } else {
                window.set_ov_top_sub_badge(format!("{:.0}%", used_pct).into());
                window.set_ov_top_sub_warn(used_pct >= 85.0);
            }
            return;
        }

        // Fallback: pick the latest quota reading with highest utilization.
        let mut latest_by_key: HashMap<
            (&str, &str, &str),
            &token_tracker_protocol::dashboard::QuotaPoint,
        > = HashMap::new();
        for q in &self.data.quota {
            let key = (q.provider.as_str(), q.account.as_str(), q.window.as_str());
            latest_by_key
                .entry(key)
                .and_modify(|cur| {
                    if q.time_ms > cur.time_ms {
                        *cur = q;
                    }
                })
                .or_insert(q);
        }
        if let Some(top) = latest_by_key.into_values().max_by(|a, b| {
            a.used
                .partial_cmp(&b.used)
                .unwrap_or(std::cmp::Ordering::Equal)
        }) {
            window.set_ov_top_sub_name(format!("{} · {}", top.provider, top.account).into());
            window.set_ov_top_sub_value(format!("{:.0}% used", top.used).into());
            window.set_ov_top_sub_subtitle(
                format!("{} · {}", top.window, format_reset(top.reset_ms, now)).into(),
            );
            window.set_ov_top_sub_progress((top.used / 100.0) as f32);
            window.set_ov_top_sub_badge(top.window.clone().into());
            window.set_ov_top_sub_warn(top.used >= 85.0);
        } else {
            window.set_ov_top_sub_name("No active subscription".into());
            window.set_ov_top_sub_value("—".into());
            window.set_ov_top_sub_subtitle("Waiting for quota readings".into());
            window.set_ov_top_sub_progress(-1.0);
            window.set_ov_top_sub_badge("".into());
            window.set_ov_top_sub_warn(false);
        }
    }

    /// Counts distinct chats active within the selected Overview time range.
    fn count_active_chats(&self, now: DateTime<Utc>) -> usize {
        let cutoff_ms = match self.range {
            TimeRange::Day => (now - Duration::hours(24)).timestamp_millis(),
            TimeRange::Week => (now - Duration::days(7)).timestamp_millis(),
            TimeRange::Month => (now - Duration::days(30)).timestamp_millis(),
            TimeRange::All => 0,
        };
        let mut ids: std::collections::HashSet<&ChatId> = std::collections::HashSet::new();
        for row in &self.data.chats {
            if cutoff_ms == 0 || row.last_active_at_ms >= cutoff_ms {
                ids.insert(&row.chat);
            }
        }
        ids.len()
    }

    /// Builds the top 5 most recently active chat rows for the Overview quick-jump card.
    fn build_recent_chats(&self, now: DateTime<Utc>) -> (Vec<ChatId>, Vec<RecentChatRow>) {
        let mut activity_last: HashMap<&ChatId, i64> = HashMap::new();
        for act in &self.data.activity {
            activity_last
                .entry(&act.chat)
                .and_modify(|ts| *ts = (*ts).max(act.hour_ms))
                .or_insert(act.hour_ms);
        }

        let mut grouped: HashMap<&ChatId, (i64, Tokens, f64, bool, Vec<&str>)> = HashMap::new();
        for row in &self.data.chats {
            let entry = grouped.entry(&row.chat).or_insert((
                activity_last.get(&row.chat).copied().unwrap_or(0),
                Tokens::default(),
                0.0,
                false,
                Vec::new(),
            ));
            entry.0 = entry.0.max(row.last_active_at_ms);
            entry.1 = add_tokens(entry.1, row.tokens);
            if let Some(usd) = row.usd {
                entry.2 += usd;
                entry.3 = true;
            }
            if !entry.4.contains(&row.model.as_str()) {
                entry.4.push(row.model.as_str());
            }
        }

        let mut sorted: Vec<(&ChatId, i64, Tokens, Option<f64>, String)> = grouped
            .into_iter()
            .map(|(id, (ts, tokens, usd, has_usd, models))| {
                (id, ts, tokens, has_usd.then_some(usd), models.join(", "))
            })
            .collect();
        sorted.sort_by_key(|row| std::cmp::Reverse(row.1));

        let mut ids = Vec::new();
        let mut rows = Vec::new();
        for (idx, (id, ts, tokens, usd, models)) in sorted.into_iter().take(5).enumerate() {
            ids.push(id.clone());
            rows.push(RecentChatRow {
                title: chat_name(id).into(),
                meta: format!("{} · {} · {models}", id.collector, id.client).into(),
                last_active: relative_time(ts, now).into(),
                tokens: compact(tokens.total()).into(),
                usd: format_usd(usd).into(),
                chat_index: idx as i32,
            });
        }
        (ids, rows)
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

/// Builds the rasterized line/area chart image, normalized Slint points, and Y-axis tick labels.
fn build_trend_chart(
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

/// Builds 7-day mini sparklines for USD value and total tokens.
fn build_sparklines(
    today: NaiveDate,
    daily_map: &BTreeMap<NaiveDate, BucketTotals>,
) -> (Vec<SparkBar>, Vec<SparkBar>) {
    let start = today - Duration::days(6);
    let points: Vec<BucketTotals> = (0..7)
        .map(|i| {
            daily_map
                .get(&(start + Duration::days(i)))
                .copied()
                .unwrap_or_default()
        })
        .collect();
    let max_usd = points
        .iter()
        .map(|p| p.usd)
        .fold(0.0_f64, f64::max)
        .max(0.01);
    let max_tok = points
        .iter()
        .map(|p| p.tokens.total())
        .max()
        .unwrap_or(1)
        .max(1) as f64;

    let usd_bars = points
        .iter()
        .map(|p| SparkBar {
            frac: (p.usd / max_usd) as f32,
        })
        .collect();
    let tok_bars = points
        .iter()
        .map(|p| SparkBar {
            frac: (p.tokens.total() as f64 / max_tok) as f32,
        })
        .collect();
    (usd_bars, tok_bars)
}

/// Converts per-model totals into the top 6 sorted horizontal share rows.
fn build_top_models(models: HashMap<String, BucketTotals>) -> Vec<ModelShareRow> {
    let mut list: Vec<(String, Tokens, Option<f64>)> = models
        .into_iter()
        .map(|(name, b)| (name, b.tokens, b.has_usd.then_some(b.usd)))
        .collect();
    list.sort_by_key(|row| std::cmp::Reverse(row.1.total()));
    let max_tok = list.first().map(|m| m.1.total().max(1)).unwrap_or(1) as f32;

    list.into_iter()
        .take(6)
        .map(|(name, tokens, usd)| ModelShareRow {
            name: name.into(),
            provider: "".into(),
            tokens_text: compact(tokens.total()).into(),
            usd_text: format_usd(usd).into(),
            share: (tokens.total() as f32 / max_tok).clamp(0.0, 1.0),
        })
        .collect()
}

/// Builds a 30-day GitHub-style intensity strip shaded 0..=4 by relative daily token volume.
fn build_heatmap(
    today: NaiveDate,
    daily_map: &BTreeMap<NaiveDate, BucketTotals>,
) -> Vec<HeatmapCell> {
    let start = today - Duration::days(29);
    let entries: Vec<(NaiveDate, BucketTotals)> = (0..30)
        .map(|i| {
            let date = start + Duration::days(i);
            (date, daily_map.get(&date).copied().unwrap_or_default())
        })
        .collect();
    let max_tok = entries
        .iter()
        .map(|(_, b)| b.tokens.total())
        .max()
        .unwrap_or(1)
        .max(1) as f64;

    entries
        .into_iter()
        .map(|(date, bucket)| {
            let total = bucket.tokens.total();
            let ratio = total as f64 / max_tok;
            let level = if total <= 0 {
                0
            } else if ratio < 0.25 {
                1
            } else if ratio < 0.50 {
                2
            } else if ratio < 0.78 {
                3
            } else {
                4
            };
            let summary = if total > 0 {
                format!(
                    "{} tokens · {}",
                    compact(total),
                    format_usd(bucket.has_usd.then_some(bucket.usd))
                )
            } else {
                "No recorded usage".into()
            };
            HeatmapCell {
                date: date.format("%b %d").to_string().into(),
                summary: summary.into(),
                level,
            }
        })
        .collect()
}
