use super::{
    State, TimeRange, add_tokens, cache_rate_text, compact, format_reset, format_usd,
    format_usd_exact, list,
    overview::{BucketTotals, TrendBucket, build_trend_chart},
    token_split_text, trend_chart,
};
use crate::{
    DemoWindow, DualLinePoint, ModelShareRow, SubscriptionTab, SubscriptionWindowCard, Theme,
};
use chrono::{DateTime, Duration, Local, NaiveDate, TimeZone, Utc};
use slint::{ComponentHandle, Global, SharedString};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use token_tracker_protocol::{
    Tokens,
    dashboard::{ChatId, DailyModel, QuotaPoint},
};

/// Canonical identity of one selectable subscription (provider + account/model-group).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SubscriptionKey {
    provider: String,
    account: String,
}

impl State {
    /// Populates the Subscriptions view for all tracked subscriptions and the active selection.
    pub(super) fn render_subscriptions(&mut self, window: &DemoWindow, now: DateTime<Utc>) {
        let mut keys: BTreeSet<SubscriptionKey> = BTreeSet::new();
        for q in &self.data.quota {
            keys.insert(SubscriptionKey {
                provider: q.provider.clone(),
                account: q.account.clone(),
            });
        }
        for v in &self.data.subscription_values {
            keys.insert(SubscriptionKey {
                provider: v.provider.clone(),
                account: v.account.clone(),
            });
        }

        let mut ordered: Vec<SubscriptionKey> = keys.into_iter().collect();
        ordered.sort_by(|a, b| {
            let score = |k: &SubscriptionKey| -> (bool, i64, i64) {
                let has_val = self
                    .data
                    .subscription_values
                    .iter()
                    .any(|v| v.provider == k.provider && v.account == k.account);
                let obs_cents = self
                    .data
                    .subscription_values
                    .iter()
                    .filter(|v| v.provider == k.provider && v.account == k.account)
                    .map(|v| (v.observed_usd * 100.0) as i64)
                    .max()
                    .unwrap_or(0);
                let max_used = self
                    .data
                    .quota
                    .iter()
                    .filter(|q| q.provider == k.provider && q.account == k.account)
                    .map(|q| (q.used * 10.0) as i64)
                    .max()
                    .unwrap_or(0);
                (has_val, obs_cents, max_used)
            };
            score(b).cmp(&score(a)).then_with(|| a.cmp(b))
        });
        let tabs: Vec<SubscriptionTab> = ordered
            .iter()
            .map(|k| SubscriptionTab {
                label: format!("{} · {}", k.provider, k.account).into(),
                sublabel: k.provider.clone().into(),
            })
            .collect();
        window.set_sub_tabs(list(tabs));

        if ordered.is_empty() {
            window.set_sub_selected_tab(0);
            window.set_sub_title("No subscriptions tracked".into());
            window.set_sub_subtitle(
                "Quota readings will appear here once collectors report them".into(),
            );
            window.set_sub_est_monthly("—".into());
            window.set_sub_est_monthly_note("No quota samples yet".into());
            window.set_sub_est_monthly_badge("".into());
            window.set_sub_est_monthly_warn(false);
            window.set_sub_observed_value("$0.00".into());
            window.set_sub_observed_note("Matched API equivalent".into());
            window.set_sub_tokens("0".into());
            window.set_sub_tokens_note("In 0 · Out 0 · Cached 0".into());
            window.set_sub_cache_rate("—".into());
            window.set_sub_cache_note("No matched models yet".into());
            window.set_sub_windows(list(Vec::new()));
            window.set_sub_quota_primary_label("".into());
            window.set_sub_quota_secondary_label("".into());
            window.set_sub_burn_subtitle("".into());
            window.set_sub_burn_image(slint::Image::default());
            window.set_sub_burn_points(list(Vec::new()));
            window.set_sub_burn_y_ticks(list(Vec::new()));
            window.set_sub_cum_subtitle("".into());
            window.set_sub_cum_image(slint::Image::default());
            window.set_sub_cum_points(list(Vec::new()));
            window.set_sub_cum_y_ticks(list(Vec::new()));
            window.set_sub_trend_subtitle("".into());
            window.set_sub_trend_image(slint::Image::default());
            window.set_sub_trend_points(list(Vec::new()));
            window.set_sub_trend_y_ticks(list(Vec::new()));
            window.set_sub_models(list(Vec::new()));
            return;
        }

        if self.selected_subscription >= ordered.len() {
            self.selected_subscription = 0;
        }
        window.set_sub_selected_tab(self.selected_subscription as i32);
        window.set_sub_range(self.sub_range.to_index());
        window.set_sub_chart_show_usd(self.sub_chart_show_usd);

        let active = &ordered[self.selected_subscription];
        window.set_sub_title(format!("{} · {}", active.provider, active.account).into());

        // Gather subscription value extrapolations for the selected subscription.
        let values: Vec<_> = self
            .data
            .subscription_values
            .iter()
            .filter(|v| v.provider == active.provider && v.account == active.account)
            .collect();

        // Pick primary value summary (prefer weekly window with monthly projection).
        let primary_val = values
            .iter()
            .find(|v| v.monthly_usd.is_some())
            .or_else(|| values.first())
            .copied();

        if let Some(val) = primary_val {
            let main_text = val
                .monthly_usd
                .map(|m| format!("{}/mo", format_usd_exact(m)))
                .unwrap_or_else(|| format!("{}/win", format_usd_exact(val.full_window_usd)));
            window.set_sub_est_monthly(main_text.into());
            let corr_note = val
                .correlation
                .map(|r| format!(" · r={r:.2}"))
                .unwrap_or_default();
            window.set_sub_est_monthly_note(
                format!(
                    "{} samples · {:.1}% observed{corr_note}",
                    val.sample_count, val.observed_points
                )
                .into(),
            );
            if val.warning.is_some() {
                window.set_sub_est_monthly_badge("Low conf.".into());
                window.set_sub_est_monthly_warn(true);
            } else {
                window.set_sub_est_monthly_badge("Reliable".into());
                window.set_sub_est_monthly_warn(false);
            }
            window.set_sub_observed_value(format_usd_exact(val.observed_usd).into());
            window.set_sub_observed_note(
                format!(
                    "Across {} window ({:.1}% used)",
                    val.window, val.observed_points
                )
                .into(),
            );
        } else {
            window.set_sub_est_monthly("—".into());
            window.set_sub_est_monthly_note("Needs more quota movement to extrapolate".into());
            window.set_sub_est_monthly_badge("".into());
            window.set_sub_est_monthly_warn(false);
            window.set_sub_observed_value("$0.00".into());
            window.set_sub_observed_note("Waiting for matched chat deltas".into());
        }

        // Build per-window cards (e.g., 5h + weekly).
        let mut by_window: BTreeMap<String, Vec<&QuotaPoint>> = BTreeMap::new();
        for q in &self.data.quota {
            if q.provider == active.provider && q.account == active.account {
                by_window.entry(q.window.clone()).or_default().push(q);
            }
        }
        let mut window_cards = Vec::new();
        for (win_name, pts) in &by_window {
            let Some(latest) = pts.iter().max_by_key(|p| p.time_ms) else {
                continue;
            };
            let matched_val = values.iter().find(|v| v.window == *win_name);
            let full_usd = matched_val
                .map(|v| format!("Est. 100%: {}", format_usd_exact(v.full_window_usd)))
                .unwrap_or_else(|| "Est. 100%: —".into());
            let monthly_usd = matched_val
                .and_then(|v| v.monthly_usd)
                .map(|m| format!("{}/mo", format_usd_exact(m)))
                .unwrap_or_default();
            let warning = matched_val
                .and_then(|v| v.warning.clone())
                .unwrap_or_default();

            window_cards.push(SubscriptionWindowCard {
                window_label: win_name.clone().into(),
                used_text: format!("{:.1}%", latest.used).into(),
                progress: (latest.used / 100.0) as f32,
                reset_text: format_reset(latest.reset_ms, now).into(),
                full_window_usd: full_usd.into(),
                monthly_usd: monthly_usd.into(),
                warning: warning.into(),
            });
        }
        window.set_sub_subtitle(format!("{} tracked quota window(s)", window_cards.len()).into());
        window.set_sub_windows(list(window_cards));

        // Build dual-line quota charts (Point-in-Time Burn + Cumulative Usage) for 5h & Weekly windows.
        self.render_subscription_quota_charts(window, &by_window, now);

        // Build Subscription Usage Trend (Tokens / API $) from hourly activity matched to this subscription.
        self.render_subscription_trend_chart(window, active, now);

        // Match chats/models belonging to this subscription for token & model breakdown.
        let mut sub_tokens = Tokens::default();
        let mut models: HashMap<String, (Tokens, f64, bool)> = HashMap::new();
        for chat in &self.data.chats {
            if chat_matches_subscription(
                &chat.chat.client,
                &chat.model,
                chat.provider.as_deref(),
                &active.provider,
                &active.account,
            ) {
                sub_tokens = add_tokens(sub_tokens, chat.tokens);
                let entry =
                    models
                        .entry(chat.model.clone())
                        .or_insert((Tokens::default(), 0.0, false));
                entry.0 = add_tokens(entry.0, chat.tokens);
                if let Some(usd) = chat.usd {
                    entry.1 += usd;
                    entry.2 = true;
                }
            }
        }

        window.set_sub_tokens(compact(sub_tokens.total()).into());
        window.set_sub_tokens_note(token_split_text(sub_tokens).into());
        window.set_sub_cache_rate(cache_rate_text(sub_tokens).into());
        window.set_sub_cache_note(format!("{} models matched", models.len()).into());

        let mut model_rows: Vec<(String, Tokens, Option<f64>)> = models
            .into_iter()
            .map(|(name, (tok, usd, has_usd))| (name, tok, has_usd.then_some(usd)))
            .collect();
        model_rows.sort_by_key(|m| std::cmp::Reverse(m.1.total()));
        let peak = model_rows.first().map(|m| m.1.total().max(1)).unwrap_or(1) as f32;

        window.set_sub_models(list(
            model_rows
                .into_iter()
                .take(8)
                .map(|(name, tok, usd)| ModelShareRow {
                    name: name.into(),
                    provider: "".into(),
                    tokens_text: compact(tok.total()).into(),
                    usd_text: format_usd(usd).into(),
                    share: (tok.total() as f32 / peak).clamp(0.0, 1.0),
                })
                .collect(),
        ));
    }

    /// Builds and renders the dual-line Point-in-Time Quota Burn and Cumulative Quota Usage charts.
    fn render_subscription_quota_charts(
        &self,
        window: &DemoWindow,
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

        let (bucket_ms, bucket_count, cutoff_ms) = quota_bucket_spec(self.sub_range, now);
        let current_bucket = now.timestamp_millis().div_euclid(bucket_ms) * bucket_ms;
        let first_bucket = current_bucket - (bucket_count as i64 - 1) * bucket_ms;

        let primary_map = primary
            .map(|(_, pts)| aggregate_quota_buckets(pts, cutoff_ms, bucket_ms))
            .unwrap_or_default();
        let secondary_map = secondary
            .map(|(_, pts)| aggregate_quota_buckets(pts, cutoff_ms, bucket_ms))
            .unwrap_or_default();

        let has_data = !primary_map.is_empty() || !secondary_map.is_empty();
        if !has_data {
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

        for idx in 0..bucket_count {
            let b_ms = first_bucket + idx as i64 * bucket_ms;
            let (label, full_date) =
                format_quota_bucket_labels(b_ms, self.sub_range, idx, bucket_count, stride);
            let p_bucket = primary_map.get(&b_ms);
            let s_bucket = secondary_map.get(&b_ms);

            let (x_frac, _) = trend_chart::point_coords(idx, bucket_count, 0.0, 1.0);

            // Point-in-Time Burn coordinates (0.0 for empty buckets when at least one series is active).
            let burn_y1 = p_bucket.map(|b| {
                let (_, y) = trend_chart::point_coords(idx, bucket_count, b.burn, burn_y_max);
                burn_primary_coords.push((x_frac, y));
                y
            });
            let burn_y2 = s_bucket.map(|b| {
                let (_, y) = trend_chart::point_coords(idx, bucket_count, b.burn, burn_y_max);
                burn_secondary_coords.push((x_frac, y));
                y
            });
            burn_points.push(DualLinePoint {
                label: label.clone().into(),
                full_date: full_date.clone().into(),
                primary_text: p_bucket
                    .map(|b| format!("{:.1}%", b.burn))
                    .unwrap_or_default()
                    .into(),
                secondary_text: s_bucket
                    .map(|b| format!("{:.1}%", b.burn))
                    .unwrap_or_default()
                    .into(),
                x_frac,
                y1_frac: burn_y1.unwrap_or(-1.0),
                y2_frac: burn_y2.unwrap_or(-1.0),
            });

            // Cumulative Usage coordinates.
            let cum_y1 = p_bucket.map(|b| {
                let (_, y) = trend_chart::point_coords(idx, bucket_count, b.used, cum_y_max);
                cum_primary_coords.push((x_frac, y));
                y
            });
            let cum_y2 = s_bucket.map(|b| {
                let (_, y) = trend_chart::point_coords(idx, bucket_count, b.used, cum_y_max);
                cum_secondary_coords.push((x_frac, y));
                y
            });
            cum_points.push(DualLinePoint {
                label: label.into(),
                full_date: full_date.into(),
                primary_text: p_bucket
                    .map(|b| format!("{:.1}%", b.used))
                    .unwrap_or_default()
                    .into(),
                secondary_text: s_bucket
                    .map(|b| format!("{:.1}%", b.used))
                    .unwrap_or_default()
                    .into(),
                x_frac,
                y1_frac: cum_y1.unwrap_or(-1.0),
                y2_frac: cum_y2.unwrap_or(-1.0),
            });
        }

        let dpr = window.window().scale_factor().max(1.0);
        let phys_w = ((self.sub_quota_chart_size.0 as f32) * dpr).round() as u32;
        let phys_h = ((self.sub_quota_chart_size.1 as f32) * dpr).round() as u32;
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

    /// Builds and renders the Subscription Usage Trend chart (Tokens / API $) from matched hourly activity.
    fn render_subscription_trend_chart(
        &self,
        window: &DemoWindow,
        active: &SubscriptionKey,
        now: DateTime<Utc>,
    ) {
        let rates = self.estimate_model_unit_rates();
        let chat_providers: HashMap<&ChatId, Option<&str>> = self
            .data
            .chats
            .iter()
            .map(|c| (&c.chat, c.provider.as_deref()))
            .collect();

        let series = match self.sub_range {
            TimeRange::Day => {
                let current_hour = now.timestamp_millis().div_euclid(3_600_000) * 3_600_000;
                let start_hour = current_hour - 23 * 3_600_000;
                let mut hourly: BTreeMap<i64, BucketTotals> = BTreeMap::new();
                for i in 0..24 {
                    hourly.insert(start_hour + i * 3_600_000, BucketTotals::default());
                }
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
                    let est_usd = rates
                        .get(&act.model)
                        .map(|rate| *rate * act.tokens.total() as f64);
                    if let Some(bucket) = hourly.get_mut(&act.hour_ms) {
                        bucket.add(act.tokens, est_usd);
                    }
                }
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
                    .collect::<Vec<_>>()
            }
            TimeRange::Week | TimeRange::Month | TimeRange::All => {
                let days_count = if self.sub_range == TimeRange::Week {
                    7
                } else {
                    30
                };
                let today = now.with_timezone(&Local).date_naive();
                let start_day = today - Duration::days(days_count - 1);
                let mut daily: BTreeMap<NaiveDate, BucketTotals> = BTreeMap::new();
                for i in 0..days_count {
                    daily.insert(start_day + Duration::days(i), BucketTotals::default());
                }

                // Track whether today already has completed daily rows for this subscription.
                let mut has_today_day_row = false;
                for row in &self.data.days {
                    let Ok(date) = NaiveDate::parse_from_str(&row.date, "%Y-%m-%d") else {
                        continue;
                    };
                    if date < start_day {
                        continue;
                    }
                    if !self.daily_model_matches_subscription(row, active) {
                        continue;
                    }
                    if date == today {
                        has_today_day_row = true;
                    }
                    if let Some(bucket) = daily.get_mut(&date) {
                        bucket.add(row.tokens, row.usd);
                    }
                }

                // Overlay live today activity when today is not yet in completed daily rows.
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
                        let est_usd = rates
                            .get(&act.model)
                            .map(|rate| *rate * act.tokens.total() as f64);
                        if let Some(bucket) = daily.get_mut(&today) {
                            bucket.add(act.tokens, est_usd);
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
                    .collect::<Vec<_>>()
            }
        };

        let dpr = window.window().scale_factor().max(1.0);
        let phys_w = ((self.sub_trend_chart_size.0 as f32) * dpr).round() as u32;
        let phys_h = ((self.sub_trend_chart_size.1 as f32) * dpr).round() as u32;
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

/// Aggregated burn and latest cumulative reading for one quota chart bucket.
struct QuotaBucket {
    burn: f64,
    used: f64,
    latest_time_ms: i64,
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

/// Returns `(bucket_size_ms, bucket_count, cutoff_ms)` for the active subscription history range.
fn quota_bucket_spec(range: TimeRange, now: DateTime<Utc>) -> (i64, usize, i64) {
    const HOUR_MS: i64 = 3_600_000;
    let now_ms = now.timestamp_millis();
    match range {
        TimeRange::Day => (HOUR_MS, 24, now_ms - 24 * HOUR_MS),
        TimeRange::Week => (6 * HOUR_MS, 28, now_ms - 7 * 24 * HOUR_MS),
        TimeRange::Month | TimeRange::All => (24 * HOUR_MS, 30, now_ms - 30 * 24 * HOUR_MS),
    }
}

/// Groups a window's quota points into time buckets, summing reset-aware burn and keeping latest cumulative usage.
fn aggregate_quota_buckets(
    points: &[&QuotaPoint],
    cutoff_ms: i64,
    bucket_ms: i64,
) -> BTreeMap<i64, QuotaBucket> {
    const RESET_JITTER_MS: i64 = 60_000;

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
        });
        entry.burn += step_burn;
        if pt.time_ms >= entry.latest_time_ms {
            entry.latest_time_ms = pt.time_ms;
            entry.used = pt.used;
        }
    }

    buckets
}

/// Formats sparse X-axis tick labels and full hover timestamps for one quota chart bucket.
fn format_quota_bucket_labels(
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

/// Heuristically associates a chat model row with a subscription tab so token and model breakdowns stay scoped.
fn chat_matches_subscription(
    client: &str,
    model: &str,
    model_provider: Option<&str>,
    sub_provider: &str,
    sub_account: &str,
) -> bool {
    let client_l = client.to_lowercase();
    let model_l = model.to_lowercase();
    let prov_l = sub_provider.to_lowercase();
    let acct_l = sub_account.to_lowercase();

    if prov_l.contains("antigravity") {
        if !client_l.contains("antigravity") {
            return false;
        }
        if acct_l.contains("gemini") {
            return model_l.contains("gemini")
                || model_provider.is_some_and(|p| p.eq_ignore_ascii_case("google"));
        }
        if acct_l.contains("claude") || acct_l.contains("gpt") {
            return model_l.contains("claude") || model_l.contains("gpt");
        }
        return true;
    }

    if prov_l.contains("codex") || prov_l.contains("openai") {
        return client_l.contains("codex")
            || (!client_l.contains("antigravity")
                && model_provider.is_some_and(|p| p.eq_ignore_ascii_case("openai")));
    }

    if prov_l.contains("anthropic") || prov_l.contains("claude") {
        return client_l.contains("claude") && !client_l.contains("antigravity");
    }

    client_l.contains(&prov_l)
}
