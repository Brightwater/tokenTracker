use super::super::{
    State, TimeRange,
    buckets::{BucketTotals, ChatSummary},
    cache_rate_text, chat_name,
    chats::quota::{format_quota_badge, summarize_chat_quota},
    compact, format_reset, format_usd, format_usd_exact, list, relative_time, token_split_text,
};
use crate::{AppWindow, HeatmapCell, RecentChatRow, SparkBar};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use std::collections::{BTreeMap, HashMap, HashSet};
use token_tracker_protocol::{
    Tokens,
    dashboard::{ChatId, QuotaEstimate},
};

/// Subscriptions with quota readings within this window take priority as the current subscription.
const RECENT_SUB_WINDOW_HOURS: i64 = 24;

impl State {
    /// Populates the Current Activity card with the live chat if active, or the selected period's chat count when idle.
    pub(super) fn render_current_activity_card(
        &self,
        window: &AppWindow,
        now: DateTime<Utc>,
        grouped_chats: &[ChatSummary<'_>],
    ) {
        let live_count = grouped_chats.iter().filter(|c| c.is_live).count();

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
                        active.id.client, active.models_joined, active.id.collector, extra
                    ),
                ),
                None => (
                    active.id.client.clone(),
                    format!(
                        "{} · {} · {}{}",
                        active.models_joined,
                        compact(active.tokens.total()),
                        active.id.collector,
                        extra
                    ),
                ),
            };
            window.set_ov_activity_badge(badge.into());
            window.set_ov_activity_value(value.into());
            window.set_ov_activity_suffix(relative_time(active.last_active_ms, now).into());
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
            Some(last) if last.last_active_ms > 0 => format!(
                "Idle · Last {} ({})",
                relative_time(last.last_active_ms, now),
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
    pub(super) fn render_top_subscription_card(&self, window: &AppWindow, now: DateTime<Utc>) {
        let mut distinct_subs: HashSet<(&str, &str)> = HashSet::new();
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
                window
                    .set_ov_top_sub_badge(format!("{:.0}% used · {}", used_pct, val.window).into());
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
        let mut ids: HashSet<&ChatId> = HashSet::new();
        for row in &self.data.chats {
            if cutoff_ms == 0 || row.last_active_at_ms >= cutoff_ms {
                ids.insert(&row.chat);
            }
        }
        ids.len()
    }
}

/// Populates the Total Tokens KPI card with token split text and its 7-day sparkline.
pub(super) fn render_tokens_card(
    window: &AppWindow,
    period_tokens: Tokens,
    today: NaiveDate,
    daily_map: &BTreeMap<NaiveDate, BucketTotals>,
) {
    window.set_ov_total_tokens(compact(period_tokens.total()).into());
    window.set_ov_token_breakdown(token_split_text(period_tokens).into());
    window.set_ov_token_sparkline(list(build_token_sparkline(today, daily_map)));
}

/// Populates the Cache Efficiency KPI card for the active period.
pub(super) fn render_cache_card(window: &AppWindow, period_tokens: Tokens) {
    window.set_ov_cache_rate(cache_rate_text(period_tokens).into());
    window.set_ov_cache_subtitle(
        format!(
            "{} cached · {} fresh input",
            compact(period_tokens.cache_read + period_tokens.cache_write),
            compact(period_tokens.input),
        )
        .into(),
    );
}

/// Builds the top 5 most recently active chat rows for the Overview quick-jump card.
pub(super) fn build_recent_chats(
    grouped_chats: &[ChatSummary<'_>],
    estimates: &[QuotaEstimate],
    now: DateTime<Utc>,
) -> (Vec<ChatId>, Vec<RecentChatRow>) {
    let chat_quota = summarize_chat_quota(estimates);
    let mut ids = Vec::new();
    let mut rows = Vec::new();
    for (idx, chat) in grouped_chats.iter().take(5).enumerate() {
        ids.push(chat.id.clone());
        let quota_burn = chat_quota
            .get(chat.id)
            .map(format_quota_badge)
            .unwrap_or_default();
        rows.push(RecentChatRow {
            title: chat_name(chat.id, chat.title).into(),
            meta: format!(
                "{} · {} · {}",
                chat.id.collector, chat.id.client, chat.models_joined
            )
            .into(),
            last_active: relative_time(chat.last_active_ms, now).into(),
            activity: if chat.is_live {
                chat.activity.unwrap_or("").into()
            } else {
                "".into()
            },
            is_live: chat.is_live,
            quota_burn: quota_burn.into(),
            tokens: compact(chat.tokens.total()).into(),
            usd: format_usd(chat.usd).into(),
            chat_index: idx as i32,
        });
    }
    (ids, rows)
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

/// Builds a 30-day GitHub-style intensity strip shaded 0..=4 by relative daily token volume.
pub(super) fn build_heatmap(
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
