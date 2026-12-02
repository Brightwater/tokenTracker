use super::{
    State, TimeRange, add_tokens, cache_rate_text, chat_name, compact, format_reset, format_usd,
    format_usd_exact, list, relative_time, token_split_text, trend_chart,
};
use crate::{DemoWindow, HeatmapCell, ModelShareRow, RecentChatRow, SparkBar, Theme, TrendPoint};
use chrono::{DateTime, Duration, Local, NaiveDate, TimeZone, Utc};
use slint::{ComponentHandle, SharedString};
use std::collections::{BTreeMap, HashMap};
use token_tracker_protocol::{Tokens, dashboard::ChatId};

/// Chats updated within this window are treated as actively running on the Overview page.
const ACTIVE_CHAT_WINDOW_MS: i64 = 5 * 60 * 1000;

/// Subscriptions with quota readings within this window take priority as the current subscription.
const RECENT_SUB_WINDOW_HOURS: i64 = 24;

/// Aggregated bucket used to build daily or hourly chart points and KPI sparklines.
#[derive(Default, Clone, Copy)]
pub(super) struct BucketTotals {
    pub(super) tokens: Tokens,
    pub(super) usd: f64,
    pub(super) has_usd: bool,
}

/// One labeled time bucket in the Usage Trend series before axis normalization.
pub(super) struct TrendBucket {
    pub(super) label: String,
    pub(super) full_date: String,
    pub(super) totals: BucketTotals,
}

/// Aggregated Overview totals, chart buckets, and per-model breakdown for one selected time range.
struct PeriodSummary {
    tokens: Tokens,
    series: Vec<TrendBucket>,
    models: HashMap<String, BucketTotals>,
}

/// One chat aggregated across all models for recency sorting and Current Activity display.
struct GroupedChat<'a> {
    id: &'a ChatId,
    last_active_at_ms: i64,
    tokens: Tokens,
    usd: Option<f64>,
    models: String,
    activity: Option<&'a str>,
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
        let series = summary.series;
        let model_totals = summary.models;

        // Group chats once for both the Current Activity KPI and Recently Active Chats card.
        let grouped_chats = self.group_chats_by_recency();

        // KPI 1: Current Activity (live chat if active, otherwise period chat count)
        self.render_current_activity_card(window, now, &grouped_chats);

        // KPI 2: Tokens + In/Out/Cached split + 7-day sparkline
        window.set_ov_total_tokens(compact(period_tokens.total()).into());
        window.set_ov_token_breakdown(token_split_text(period_tokens).into());
        window.set_ov_token_sparkline(list(build_token_sparkline(today_local, &daily_map)));

        // KPI 3: Top Recent / Current Subscription
        self.render_top_subscription_card(window, now);

        // KPI 4: Cache Efficiency
        window.set_ov_cache_rate(cache_rate_text(period_tokens).into());
        window.set_ov_cache_subtitle(
            format!(
                "{} cached · {} fresh input",
                compact(period_tokens.cache_read + period_tokens.cache_write),
                compact(period_tokens.input),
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
        let (recent_ids, recent_rows) = build_recent_chats(&grouped_chats, now);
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
    pub(super) fn estimate_model_unit_rates(&self) -> HashMap<String, f64> {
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

    /// Populates the Current Activity card with the live chat if active, or the selected period's chat count when idle.
    fn render_current_activity_card(
        &self,
        window: &DemoWindow,
        now: DateTime<Utc>,
        grouped_chats: &[GroupedChat<'_>],
    ) {
        let now_ms = now.timestamp_millis();
        let live_count = grouped_chats
            .iter()
            .filter(|c| {
                c.last_active_at_ms > 0 && now_ms - c.last_active_at_ms <= ACTIVE_CHAT_WINDOW_MS
            })
            .count();

        if live_count > 0
            && let Some(active) = grouped_chats.first()
        {
            let badge = if live_count > 1 {
                format!("{live_count} LIVE")
            } else {
                "LIVE".into()
            };
            let extra = if live_count > 1 {
                format!(" · +{} more active", live_count - 1)
            } else {
                String::new()
            };
            let (value, subtitle) = match active.activity {
                Some(status) => (
                    status.to_owned(),
                    format!(
                        "{} · {} · {}{}",
                        active.id.client, active.models, active.id.collector, extra
                    ),
                ),
                None => (
                    active.id.client.clone(),
                    format!(
                        "{} · {} · {}{}",
                        active.models,
                        compact(active.tokens.total()),
                        active.id.collector,
                        extra
                    ),
                ),
            };
            window.set_ov_activity_badge(badge.into());
            window.set_ov_activity_value(value.into());
            window.set_ov_activity_suffix(relative_time(active.last_active_at_ms, now).into());
            window.set_ov_activity_subtitle(subtitle.into());
            window.set_ov_activity_chat_index(0);
            return;
        }

        let active_in_period = self.count_active_chats(now);
        let period_suffix = match self.range {
            TimeRange::Day => "in 24H",
            TimeRange::Week => "in 7D",
            TimeRange::Month => "in 30D",
            TimeRange::All => "all time",
        };
        let count_text = if active_in_period == 1 {
            "1 chat".into()
        } else {
            format!("{active_in_period} chats")
        };
        let subtitle = match grouped_chats.first() {
            Some(last) if last.last_active_at_ms > 0 => format!(
                "Idle · Last {} ({})",
                relative_time(last.last_active_at_ms, now),
                last.id.client
            ),
            _ => "Idle · No chats recorded yet".into(),
        };

        window.set_ov_activity_badge("".into());
        window.set_ov_activity_value(count_text.into());
        window.set_ov_activity_suffix(period_suffix.into());
        window.set_ov_activity_subtitle(subtitle.into());
        window.set_ov_activity_chat_index(-1);
    }

    /// Picks the most recently active subscription and populates the Top Subscription overview card.
    fn render_top_subscription_card(&self, window: &DemoWindow, now: DateTime<Utc>) {
        let mut distinct_subs: std::collections::HashSet<(&str, &str)> =
            std::collections::HashSet::new();
        let mut latest_sub_time: HashMap<(&str, &str), i64> = HashMap::new();
        for q in &self.data.quota {
            let key = (q.provider.as_str(), q.account.as_str());
            distinct_subs.insert(key);
            latest_sub_time
                .entry(key)
                .and_modify(|ts| *ts = (*ts).max(q.time_ms))
                .or_insert(q.time_ms);
        }
        for v in &self.data.subscription_values {
            distinct_subs.insert((v.provider.as_str(), v.account.as_str()));
        }

        let sub_count = distinct_subs.len();
        let card_title = if sub_count > 1 {
            format!("TOP SUBSCRIPTION · 1 OF {sub_count}")
        } else {
            "CURRENT SUBSCRIPTION".into()
        };
        window.set_ov_top_sub_title(card_title.into());

        let recent_cutoff_ms = (now - Duration::hours(RECENT_SUB_WINDOW_HOURS)).timestamp_millis();

        // Prefer subscriptions active in the last 24h, then weekly->monthly projections, then observed USD.
        let best_value = self.data.subscription_values.iter().max_by(|a, b| {
            let a_recent = latest_sub_time
                .get(&(a.provider.as_str(), a.account.as_str()))
                .copied()
                .unwrap_or(0)
                >= recent_cutoff_ms;
            let b_recent = latest_sub_time
                .get(&(b.provider.as_str(), b.account.as_str()))
                .copied()
                .unwrap_or(0)
                >= recent_cutoff_ms;
            let a_weekly = a.monthly_usd.is_some();
            let b_weekly = b.monthly_usd.is_some();
            a_recent
                .cmp(&b_recent)
                .then_with(|| a_weekly.cmp(&b_weekly))
                .then_with(|| {
                    a.observed_usd
                        .partial_cmp(&b.observed_usd)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });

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

            window.set_ov_top_sub_value(display_val.into());
            window.set_ov_top_sub_value_suffix("API value".into());
            window.set_ov_top_sub_subtitle(
                format!("{} · {} · {}", val.provider, val.account, reset_str).into(),
            );
            window.set_ov_top_sub_progress((used_pct / 100.0) as f32);
            if val.warning.is_some() {
                window.set_ov_top_sub_badge("Low conf.".into());
                window.set_ov_top_sub_warn(true);
            } else {
                window.set_ov_top_sub_badge(format!("{:.0}% {}", used_pct, val.window).into());
                window.set_ov_top_sub_warn(used_pct >= 85.0);
            }
            return;
        }

        // Fallback: pick the latest recent quota reading with highest utilization.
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
            let a_recent = a.time_ms >= recent_cutoff_ms;
            let b_recent = b.time_ms >= recent_cutoff_ms;
            a_recent.cmp(&b_recent).then_with(|| {
                a.used
                    .partial_cmp(&b.used)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        }) {
            window.set_ov_top_sub_value(format!("{:.0}%", top.used).into());
            window.set_ov_top_sub_value_suffix("used".into());
            window.set_ov_top_sub_subtitle(
                format!(
                    "{} · {} · {}",
                    top.provider,
                    top.account,
                    format_reset(top.reset_ms, now)
                )
                .into(),
            );
            window.set_ov_top_sub_progress((top.used / 100.0) as f32);
            window.set_ov_top_sub_badge(top.window.clone().into());
            window.set_ov_top_sub_warn(top.used >= 85.0);
        } else {
            window.set_ov_top_sub_value("—".into());
            window.set_ov_top_sub_value_suffix("".into());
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

    /// Aggregates per-model chat rows by chat ID and sorts them from most to least recently active.
    fn group_chats_by_recency(&self) -> Vec<GroupedChat<'_>> {
        let mut activity_last: HashMap<&ChatId, i64> = HashMap::new();
        for act in &self.data.activity {
            activity_last
                .entry(&act.chat)
                .and_modify(|ts| *ts = (*ts).max(act.hour_ms))
                .or_insert(act.hour_ms);
        }

        /// Mutable accumulator for grouping per-model rows belonging to one chat.
        struct ChatAccumulator<'a> {
            last_active_at_ms: i64,
            tokens: Tokens,
            usd: f64,
            has_usd: bool,
            models: Vec<&'a str>,
            latest_activity: Option<(i64, &'a str)>,
        }

        let mut grouped: HashMap<&ChatId, ChatAccumulator<'_>> = HashMap::new();
        for row in &self.data.chats {
            let entry = grouped.entry(&row.chat).or_insert(ChatAccumulator {
                last_active_at_ms: activity_last.get(&row.chat).copied().unwrap_or(0),
                tokens: Tokens::default(),
                usd: 0.0,
                has_usd: false,
                models: Vec::new(),
                latest_activity: None,
            });
            entry.last_active_at_ms = entry.last_active_at_ms.max(row.last_active_at_ms);
            entry.tokens = add_tokens(entry.tokens, row.tokens);
            if let Some(usd) = row.usd {
                entry.usd += usd;
                entry.has_usd = true;
            }
            if !entry.models.contains(&row.model.as_str()) {
                entry.models.push(row.model.as_str());
            }
            if let Some(act) = row.activity.as_deref()
                && entry
                    .latest_activity
                    .is_none_or(|(prev_ts, _)| row.last_active_at_ms >= prev_ts)
            {
                entry.latest_activity = Some((row.last_active_at_ms, act));
            }
        }

        let mut sorted: Vec<GroupedChat<'_>> = grouped
            .into_iter()
            .map(|(id, acc)| GroupedChat {
                id,
                last_active_at_ms: acc.last_active_at_ms,
                tokens: acc.tokens,
                usd: acc.has_usd.then_some(acc.usd),
                models: acc.models.join(", "),
                activity: acc.latest_activity.map(|(_, status)| status),
            })
            .collect();
        sorted.sort_by_key(|row| std::cmp::Reverse(row.last_active_at_ms));
        sorted
    }
}

/// Builds the top 5 most recently active chat rows for the Overview quick-jump card.
fn build_recent_chats(
    grouped_chats: &[GroupedChat<'_>],
    now: DateTime<Utc>,
) -> (Vec<ChatId>, Vec<RecentChatRow>) {
    let now_ms = now.timestamp_millis();
    let mut ids = Vec::new();
    let mut rows = Vec::new();
    for (idx, chat) in grouped_chats.iter().take(5).enumerate() {
        let is_live =
            chat.last_active_at_ms > 0 && now_ms - chat.last_active_at_ms <= ACTIVE_CHAT_WINDOW_MS;
        ids.push(chat.id.clone());
        rows.push(RecentChatRow {
            title: chat_name(chat.id).into(),
            meta: format!(
                "{} · {} · {}",
                chat.id.collector, chat.id.client, chat.models
            )
            .into(),
            last_active: relative_time(chat.last_active_at_ms, now).into(),
            activity: if is_live {
                chat.activity.unwrap_or("").into()
            } else {
                "".into()
            },
            is_live,
            tokens: compact(chat.tokens.total()).into(),
            usd: format_usd(chat.usd).into(),
            chat_index: idx as i32,
        });
    }
    (ids, rows)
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

/// Builds a 7-day mini sparkline for total tokens.
fn build_token_sparkline(
    today: NaiveDate,
    daily_map: &BTreeMap<NaiveDate, BucketTotals>,
) -> Vec<SparkBar> {
    let start = today - Duration::days(6);
    let points: Vec<BucketTotals> = (0..7)
        .map(|i| {
            daily_map
                .get(&(start + Duration::days(i)))
                .copied()
                .unwrap_or_default()
        })
        .collect();
    let max_tok = points
        .iter()
        .map(|p| p.tokens.total())
        .max()
        .unwrap_or(1)
        .max(1) as f64;

    points
        .iter()
        .map(|p| SparkBar {
            frac: (p.tokens.total() as f64 / max_tok) as f32,
        })
        .collect()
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
