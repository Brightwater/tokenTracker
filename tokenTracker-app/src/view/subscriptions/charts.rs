use super::SubscriptionKey;
use crate::view::{
    State, TimeRange,
    buckets::{
        BucketTotals, TrendBucket, build_trend_chart, format_bucket_labels,
        hourly_buckets_to_series, init_24h_buckets, physical_chart_size, time_bucket_spec,
    },
    list, trend_chart,
};
use crate::{AppWindow, DualLinePoint, Theme};
use chrono::{DateTime, Duration, Local, NaiveDate, TimeZone, Utc};
use slint::{Global, SharedString};
use std::collections::{BTreeMap, HashMap};
use token_tracker_protocol::{
    ANTIGRAVITY_CLAUDE_GPT_GROUP, ANTIGRAVITY_GEMINI_GROUP, RESET_JITTER_MS,
    antigravity_model_group, client_matches_provider,
    dashboard::{ChatId, DailyModel, QuotaPoint},
    is_antigravity_client,
};

/// Aggregated burn and latest cumulative reading for one quota chart bucket.
struct QuotaBucket {
    burn: f64,
    used: f64,
    latest_time_ms: i64,
    reset_ms: Option<i64>,
}

impl State {
    /// Builds and renders the dual-line Quota Burn and Quota % History charts.
    pub(super) fn render_subscription_quota_charts(
        &self,
        window: &AppWindow,
        by_window: &BTreeMap<String, Vec<&QuotaPoint>>,
        now: DateTime<Utc>,
    ) {
        let mut windows: Vec<(&String, &Vec<&QuotaPoint>)> = by_window.iter().collect();
        windows.sort_by_key(|(name, _)| window_sort_rank(name));

        let primary = windows.first().copied();
        let secondary = windows.get(1).copied();

        window.set_sub_quota_primary_label(primary.map(|(n, _)| n.as_str()).unwrap_or("").into());
        window
            .set_sub_quota_secondary_label(secondary.map(|(n, _)| n.as_str()).unwrap_or("").into());

        let (bucket_ms, bucket_count, cutoff_ms) = time_bucket_spec(self.sub_range, now);
        let current_bucket = now.timestamp_millis().div_euclid(bucket_ms) * bucket_ms;
        let first_bucket = current_bucket - (bucket_count as i64 - 1) * bucket_ms;

        let primary_map = primary
            .map(|(_, pts)| aggregate_quota_buckets(pts, cutoff_ms, bucket_ms))
            .unwrap_or_default();
        let secondary_map = secondary
            .map(|(_, pts)| aggregate_quota_buckets(pts, cutoff_ms, bucket_ms))
            .unwrap_or_default();

        if primary_map.is_empty() && secondary_map.is_empty() {
            window.set_sub_burn_subtitle("No quota samples in this window".into());
            window.set_sub_burn_image(slint::Image::default());
            window.set_sub_burn_points(list(Vec::new()));
            window.set_sub_burn_y_ticks(list(Vec::new()));
            window.set_sub_cum_subtitle("No quota samples in this window".into());
            window.set_sub_cum_image(slint::Image::default());
            window.set_sub_cum_points(list(Vec::new()));
            window.set_sub_cum_y_ticks(list(Vec::new()));
            return;
        }

        let mut burn_max = 0.0_f64;
        for b in primary_map.values().chain(secondary_map.values()) {
            burn_max = burn_max.max(b.burn);
        }
        let burn_y_max = trend_chart::nice_percent_ceiling(burn_max);
        let burn_y_ticks: Vec<SharedString> = trend_chart::percent_y_ticks(burn_y_max)
            .into_iter()
            .map(SharedString::from)
            .collect();

        let cum_y_max = 100.0_f64;
        let cum_y_ticks: Vec<SharedString> = trend_chart::percent_y_ticks(cum_y_max)
            .into_iter()
            .map(SharedString::from)
            .collect();

        let stride = (bucket_count / 6).max(1);
        let mut burn_points = Vec::with_capacity(bucket_count);
        let mut cum_points = Vec::with_capacity(bucket_count);
        let mut burn_primary_coords = Vec::new();
        let mut burn_secondary_coords = Vec::new();
        let mut cum_primary_coords = Vec::new();
        let mut cum_secondary_coords = Vec::new();

        let has_primary = !primary_map.is_empty();
        let has_secondary = !secondary_map.is_empty();
        let mut last_primary_cum =
            primary.and_then(|(_, pts)| latest_reading_before(pts, first_bucket));
        let mut last_secondary_cum =
            secondary.and_then(|(_, pts)| latest_reading_before(pts, first_bucket));

        for idx in 0..bucket_count {
            let b_ms = first_bucket + idx as i64 * bucket_ms;
            let bucket_end_ms = b_ms + bucket_ms;
            let (label, full_date) =
                format_bucket_labels(b_ms, self.sub_range, idx, bucket_count, stride);
            let p_bucket = primary_map.get(&b_ms);
            let s_bucket = secondary_map.get(&b_ms);
            let (x_frac, _) = trend_chart::point_coords(idx, bucket_count, 0.0, 1.0);

            // Zero-fill idle buckets on Quota Burn so gaps drop to 0% instead of bridging diagonally.
            let (burn_y1, burn_p_text) = if has_primary {
                let burn = p_bucket.map(|b| b.burn).unwrap_or(0.0);
                let (_, y) = trend_chart::point_coords(idx, bucket_count, burn, burn_y_max);
                burn_primary_coords.push((x_frac, y));
                (y, format!("{burn:.1}%"))
            } else {
                (-1.0, String::new())
            };
            let (burn_y2, burn_s_text) = if has_secondary {
                let burn = s_bucket.map(|b| b.burn).unwrap_or(0.0);
                let (_, y) = trend_chart::point_coords(idx, bucket_count, burn, burn_y_max);
                burn_secondary_coords.push((x_frac, y));
                (y, format!("{burn:.1}%"))
            } else {
                (-1.0, String::new())
            };
            burn_points.push(DualLinePoint {
                label: label.clone().into(),
                full_date: full_date.clone().into(),
                primary_text: burn_p_text.into(),
                secondary_text: burn_s_text.into(),
                x_frac,
                y1_frac: burn_y1,
                y2_frac: burn_y2,
            });

            // Carry cumulative % flat across idle buckets and drop to 0% once the window resets.
            let p_cum = resolve_cumulative_bucket(p_bucket, &mut last_primary_cum, bucket_end_ms);
            let s_cum = resolve_cumulative_bucket(s_bucket, &mut last_secondary_cum, bucket_end_ms);

            let cum_y1 = p_cum.map(|used| {
                let (_, y) = trend_chart::point_coords(idx, bucket_count, used, cum_y_max);
                cum_primary_coords.push((x_frac, y));
                y
            });
            let cum_y2 = s_cum.map(|used| {
                let (_, y) = trend_chart::point_coords(idx, bucket_count, used, cum_y_max);
                cum_secondary_coords.push((x_frac, y));
                y
            });
            cum_points.push(DualLinePoint {
                label: label.into(),
                full_date: full_date.into(),
                primary_text: p_cum
                    .map(|used| format!("{used:.1}%"))
                    .unwrap_or_default()
                    .into(),
                secondary_text: s_cum
                    .map(|used| format!("{used:.1}%"))
                    .unwrap_or_default()
                    .into(),
                x_frac,
                y1_frac: cum_y1.unwrap_or(-1.0),
                y2_frac: cum_y2.unwrap_or(-1.0),
            });
        }

        let (phys_w, phys_h, dpr) = physical_chart_size(window, self.sub_quota_chart_size);
        let theme_mode = Theme::get(window).get_mode();

        let burn_image = trend_chart::render_dual_line_image(
            &burn_primary_coords,
            &burn_secondary_coords,
            theme_mode,
            phys_w,
            phys_h,
            dpr,
        );
        let cum_image = trend_chart::render_dual_line_image(
            &cum_primary_coords,
            &cum_secondary_coords,
            theme_mode,
            phys_w,
            phys_h,
            dpr,
        );

        let bucket_desc = match self.sub_range {
            TimeRange::Day => "hourly % burned",
            TimeRange::Week => "6h % burned",
            TimeRange::Month | TimeRange::All => "daily % burned",
        };
        window.set_sub_burn_subtitle(format!("{} · {bucket_desc}", self.sub_range.label()).into());
        window.set_sub_burn_image(burn_image);
        window.set_sub_burn_points(list(burn_points));
        window.set_sub_burn_y_ticks(list(burn_y_ticks));

        window
            .set_sub_cum_subtitle(format!("{} · % of window limit", self.sub_range.label()).into());
        window.set_sub_cum_image(cum_image);
        window.set_sub_cum_points(list(cum_points));
        window.set_sub_cum_y_ticks(list(cum_y_ticks));
    }

    /// Builds and renders the Subscription Token Usage chart (Tokens / API $) for the active subscription.
    pub(super) fn render_subscription_trend_chart(
        &self,
        window: &AppWindow,
        active: &SubscriptionKey,
        now: DateTime<Utc>,
    ) {
        let chat_providers: HashMap<&ChatId, Option<&str>> = self
            .data
            .chats
            .iter()
            .map(|c| (&c.chat, c.provider.as_deref()))
            .collect();

        let series = match self.sub_range {
            TimeRange::Day => self.build_subscription_day_series(active, now, &chat_providers),
            TimeRange::Week | TimeRange::Month | TimeRange::All => {
                let days_count = if self.sub_range == TimeRange::Week {
                    7
                } else {
                    30
                };
                self.build_subscription_days_series(active, now, days_count, &chat_providers)
            }
        };

        let (phys_w, phys_h, dpr) = physical_chart_size(window, self.sub_trend_chart_size);
        let theme_mode = Theme::get(window).get_mode();

        let (image, points, y_ticks) = build_trend_chart(
            &series,
            self.sub_chart_show_usd,
            theme_mode,
            phys_w,
            phys_h,
            dpr,
        );

        let cadence = if self.sub_range == TimeRange::Day {
            "hourly"
        } else {
            "daily"
        };
        let metric = if self.sub_chart_show_usd {
            "estimated API $"
        } else {
            "total tokens"
        };
        window.set_sub_trend_subtitle(
            format!("{} · {cadence} {metric}", self.sub_range.label()).into(),
        );
        window.set_sub_trend_image(image);
        window.set_sub_trend_points(list(points));
        window.set_sub_trend_y_ticks(list(y_ticks));
    }

    /// Aggregates the last 24 hours of live activity matching `active` into hourly trend buckets.
    fn build_subscription_day_series(
        &self,
        active: &SubscriptionKey,
        now: DateTime<Utc>,
        chat_providers: &HashMap<&ChatId, Option<&str>>,
    ) -> Vec<TrendBucket> {
        let (start_hour, mut hourly) = init_24h_buckets(now);
        for act in &self.data.activity {
            if act.hour_ms < start_hour {
                continue;
            }
            let model_provider = chat_providers.get(&act.chat).copied().flatten();
            if !chat_matches_subscription(
                &act.chat.client,
                &act.model,
                model_provider,
                &active.provider,
                &active.account,
            ) {
                continue;
            }
            if let Some(bucket) = hourly.get_mut(&act.hour_ms) {
                bucket.add(act.tokens, act.usd);
            }
        }
        hourly_buckets_to_series(hourly)
    }

    /// Aggregates completed daily rows and live today activity matching `active` into daily trend buckets.
    fn build_subscription_days_series(
        &self,
        active: &SubscriptionKey,
        now: DateTime<Utc>,
        days_count: i64,
        chat_providers: &HashMap<&ChatId, Option<&str>>,
    ) -> Vec<TrendBucket> {
        let today = now.with_timezone(&Local).date_naive();
        let start_day = today - Duration::days(days_count - 1);
        let mut daily: BTreeMap<NaiveDate, BucketTotals> = BTreeMap::new();
        for i in 0..days_count {
            daily.insert(start_day + Duration::days(i), BucketTotals::default());
        }

        let mut has_today_day_row = false;
        for row in &self.data.days {
            let Ok(date) = NaiveDate::parse_from_str(&row.date, "%Y-%m-%d") else {
                continue;
            };
            if date < start_day || !self.daily_model_matches_subscription(row, active) {
                continue;
            }
            if date == today {
                has_today_day_row = true;
            }
            if let Some(bucket) = daily.get_mut(&date) {
                bucket.add(row.tokens, row.usd);
            }
        }

        // Overlay live today activity when today is not yet present in completed daily rows.
        if !has_today_day_row {
            for act in &self.data.activity {
                let Some(dt) = Utc.timestamp_millis_opt(act.hour_ms).single() else {
                    continue;
                };
                if dt.with_timezone(&Local).date_naive() != today {
                    continue;
                }
                let model_provider = chat_providers.get(&act.chat).copied().flatten();
                if !chat_matches_subscription(
                    &act.chat.client,
                    &act.model,
                    model_provider,
                    &active.provider,
                    &active.account,
                ) {
                    continue;
                }
                if let Some(bucket) = daily.get_mut(&today) {
                    bucket.add(act.tokens, act.usd);
                }
            }
        }

        let stride = if days_count <= 7 { 1 } else { 5 };
        daily
            .into_iter()
            .enumerate()
            .map(|(idx, (date, totals))| {
                let label = if idx % stride == 0 || idx == days_count as usize - 1 {
                    date.format("%b %d").to_string()
                } else {
                    String::new()
                };
                TrendBucket {
                    label,
                    full_date: date.format("%b %d").to_string(),
                    totals,
                }
            })
            .collect()
    }

    /// Matches a historical daily model row to the selected subscription, falling back to chat/model hints for older aggregators.
    fn daily_model_matches_subscription(&self, row: &DailyModel, active: &SubscriptionKey) -> bool {
        if let Some(client) = row.client.as_deref() {
            return chat_matches_subscription(
                client,
                &row.model,
                row.provider.as_deref(),
                &active.provider,
                &active.account,
            );
        }

        // Fallback when talking to an aggregator that does not yet emit `DailyModel.client`.
        let mut saw_model_in_chats = false;
        for chat in &self.data.chats {
            if chat.model == row.model {
                saw_model_in_chats = true;
                if chat_matches_subscription(
                    &chat.chat.client,
                    &chat.model,
                    chat.provider.as_deref(),
                    &active.provider,
                    &active.account,
                ) {
                    return true;
                }
            }
        }
        if saw_model_in_chats {
            return false;
        }

        let model_l = row.model.to_lowercase();
        let prov_l = active.provider.to_lowercase();
        let acct_l = active.account.to_lowercase();
        if prov_l.contains("codex") || prov_l.contains("openai") {
            return model_l.contains("codex")
                || model_l.starts_with("gpt-")
                || model_l.starts_with("o1")
                || model_l.starts_with("o3")
                || model_l.starts_with("o4");
        }
        if prov_l.contains("antigravity") {
            if acct_l.contains("gemini") {
                return model_l.contains("gemini");
            }
            if acct_l.contains("claude") || acct_l.contains("gpt") {
                return model_l.contains("claude") || model_l.contains("gpt");
            }
        }
        if prov_l.contains("anthropic") || prov_l.contains("claude") {
            return model_l.contains("claude");
        }
        false
    }
}

/// Orders quota windows so short-horizon windows (e.g. 5h) appear before weekly windows.
fn window_sort_rank(name: &str) -> (u8, String) {
    let lower = name.to_lowercase();
    let rank = if lower.contains("5h") || lower.contains("hour") {
        0
    } else if lower.contains("week") || lower.contains("7d") {
        1
    } else {
        2
    };
    (rank, lower)
}

/// Groups a window's quota points into time buckets, summing reset-aware burn and keeping latest cumulative usage.
fn aggregate_quota_buckets(
    points: &[&QuotaPoint],
    cutoff_ms: i64,
    bucket_ms: i64,
) -> BTreeMap<i64, QuotaBucket> {
    let mut sorted: Vec<&QuotaPoint> = points.to_vec();
    sorted.sort_by_key(|p| p.time_ms);

    let mut buckets: BTreeMap<i64, QuotaBucket> = BTreeMap::new();
    for (idx, pt) in sorted.iter().enumerate() {
        if pt.time_ms < cutoff_ms {
            continue;
        }
        let step_burn = pt.burn.unwrap_or_else(|| {
            if idx == 0 {
                0.0
            } else {
                let prev = sorted[idx - 1];
                let reset_advanced = match (prev.reset_ms, pt.reset_ms) {
                    (Some(pr), Some(cr)) => cr > pr + RESET_JITTER_MS,
                    _ => false,
                };
                if reset_advanced || pt.used + 5.0 < prev.used {
                    pt.used.max(0.0)
                } else {
                    (pt.used - prev.used).max(0.0)
                }
            }
        });

        let bucket_start = pt.time_ms.div_euclid(bucket_ms) * bucket_ms;
        let entry = buckets.entry(bucket_start).or_insert(QuotaBucket {
            burn: 0.0,
            used: pt.used,
            latest_time_ms: pt.time_ms,
            reset_ms: pt.reset_ms,
        });
        entry.burn += step_burn;
        if pt.time_ms >= entry.latest_time_ms {
            entry.latest_time_ms = pt.time_ms;
            entry.used = pt.used;
            entry.reset_ms = pt.reset_ms;
        }
    }

    buckets
}

/// Finds the latest `(used, reset_ms)` reading strictly before `before_ms` to seed cumulative carry-forward.
fn latest_reading_before(points: &[&QuotaPoint], before_ms: i64) -> Option<(f64, Option<i64>)> {
    points
        .iter()
        .filter(|p| p.time_ms < before_ms)
        .max_by_key(|p| p.time_ms)
        .map(|p| (p.used, p.reset_ms))
}

/// Resolves one bucket's cumulative `% used`, carrying forward flat while in-window and dropping to `0%` after reset.
fn resolve_cumulative_bucket(
    bucket: Option<&QuotaBucket>,
    last_state: &mut Option<(f64, Option<i64>)>,
    bucket_end_ms: i64,
) -> Option<f64> {
    if let Some(b) = bucket {
        *last_state = Some((b.used, b.reset_ms));
        return Some(b.used);
    }
    let (prev_used, prev_reset) = (*last_state)?;
    if prev_reset.is_some_and(|reset| bucket_end_ms > reset) {
        *last_state = Some((0.0, None));
        Some(0.0)
    } else {
        Some(prev_used)
    }
}

/// Heuristically associates a chat model row with a subscription tab so token and model breakdowns stay scoped.
pub(super) fn chat_matches_subscription(
    client: &str,
    model: &str,
    model_provider: Option<&str>,
    sub_provider: &str,
    sub_account: &str,
) -> bool {
    let prov_l = sub_provider.to_ascii_lowercase();
    let acct_l = sub_account.to_ascii_lowercase();

    if prov_l.contains("antigravity") {
        if !is_antigravity_client(client) {
            return false;
        }
        let group = antigravity_model_group(model, model_provider);
        if acct_l.contains("gemini") {
            return group == Some(ANTIGRAVITY_GEMINI_GROUP);
        }
        if acct_l.contains("claude") || acct_l.contains("gpt") {
            return group == Some(ANTIGRAVITY_CLAUDE_GPT_GROUP);
        }
        return true;
    }

    if is_antigravity_client(client) {
        return false;
    }
    if client_matches_provider(client, &prov_l) {
        return true;
    }
    if prov_l.contains("codex") || prov_l.contains("openai") {
        return model_provider.is_some_and(|p| p.eq_ignore_ascii_case("openai"));
    }
    client.to_ascii_lowercase().contains(&prov_l)
}

#[cfg(test)]
mod tests {
    use super::{QuotaBucket, resolve_cumulative_bucket};

    /// Verifies cumulative quota history stays flat across idle buckets in-window and drops to 0% after reset.
    #[test]
    fn cumulative_bucket_carries_flat_and_resets_to_zero() {
        let mut last = None;
        // Before any sample exists, empty buckets remain unset.
        assert_eq!(resolve_cumulative_bucket(None, &mut last, 1_000), None);

        // Observed 60% usage with window reset at t=5_000.
        let sample = QuotaBucket {
            burn: 60.0,
            used: 60.0,
            latest_time_ms: 2_000,
            reset_ms: Some(5_000),
        };
        assert_eq!(
            resolve_cumulative_bucket(Some(&sample), &mut last, 3_000),
            Some(60.0)
        );

        // Idle bucket before reset stays flat at 60%.
        assert_eq!(
            resolve_cumulative_bucket(None, &mut last, 4_000),
            Some(60.0)
        );

        // Idle bucket past reset drops cleanly to 0% and remains 0% on subsequent idle buckets.
        assert_eq!(resolve_cumulative_bucket(None, &mut last, 6_000), Some(0.0));
        assert_eq!(resolve_cumulative_bucket(None, &mut last, 7_000), Some(0.0));
    }
}
