use super::ChatSummary;
use crate::{
    ChatBurnBucket, ChatLegendItem, DemoWindow, Theme,
    view::{
        ChatSort, State, TimeRange,
        buckets::{format_bucket_labels, time_bucket_spec},
        chat_name, compact, list, trend_chart,
    },
};
use chrono::{DateTime, Utc};
use slint::{Color, ComponentHandle, Global, SharedString};
use std::collections::{HashMap, HashSet};
use token_tracker_protocol::dashboard::ChatId;

/// Maximum number of individual chats plotted simultaneously on the Chat Token Burn chart.
const MAX_PLOTTED_CHATS: usize = 6;

impl State {
    /// Builds and renders the multi-chat token burn chart, returning each plotted chat's assigned color.
    pub(super) fn render_chat_burn_chart(
        &self,
        window: &DemoWindow,
        summaries: &[ChatSummary<'_>],
        selected_idx: usize,
        now: DateTime<Utc>,
    ) -> HashMap<ChatId, Color> {
        let (bucket_ms, bucket_count, cutoff_ms) = time_bucket_spec(self.chat_range, now);
        let current_bucket = now.timestamp_millis().div_euclid(bucket_ms) * bucket_ms;
        let first_bucket = current_bucket - (bucket_count as i64 - 1) * bucket_ms;

        // Accumulate per-chat token burn into time buckets from live hourly activity.
        let mut per_chat: HashMap<&ChatId, HashMap<i64, i64>> = HashMap::new();
        let mut chat_totals: HashMap<&ChatId, i64> = HashMap::new();
        let mut has_activity_history: HashSet<&ChatId> = HashSet::new();
        for act in &self.data.activity {
            has_activity_history.insert(&act.chat);
            if act.hour_ms < cutoff_ms {
                continue;
            }
            let total = act.tokens.total();
            if total <= 0 {
                continue;
            }
            let b_ms = act.hour_ms.div_euclid(bucket_ms) * bucket_ms;
            if b_ms < first_bucket || b_ms > current_bucket {
                continue;
            }
            *per_chat
                .entry(&act.chat)
                .or_default()
                .entry(b_ms)
                .or_insert(0) += total;
            *chat_totals.entry(&act.chat).or_insert(0) += total;
        }

        // Fall back to snapshot totals at `last_active_ms` for pre-backfill chats (e.g. older/expired Codex chats)
        // that have no post-startup hourly delta rows in `Dashboard.activity`.
        for summary in summaries {
            if has_activity_history.contains(summary.id) {
                continue;
            }
            let total = summary.tokens.total();
            if total <= 0 || summary.last_active_ms < cutoff_ms {
                continue;
            }
            let b_ms = summary.last_active_ms.div_euclid(bucket_ms) * bucket_ms;
            if b_ms < first_bucket || b_ms > current_bucket {
                continue;
            }
            *per_chat
                .entry(summary.id)
                .or_default()
                .entry(b_ms)
                .or_insert(0) += total;
            *chat_totals.entry(summary.id).or_insert(0) += total;
        }

        if chat_totals.is_empty() {
            window.set_chat_chart_subtitle(
                format!("{} · no recorded token burn", self.chat_range.label()).into(),
            );
            window.set_chat_chart_legend(list(Vec::new()));
            window.set_chat_chart_image(slint::Image::default());
            window.set_chat_chart_points(list(Vec::new()));
            window.set_chat_chart_y_ticks(list(Vec::new()));
            return HashMap::new();
        }

        // Select the top MAX_PLOTTED_CHATS across the active 24h/7d/30d window by token burn
        // (or by API value when explicitly sorted by Highest Value).
        let summary_by_id: HashMap<&ChatId, &ChatSummary<'_>> =
            summaries.iter().map(|s| (s.id, s)).collect();
        let mut ranked: Vec<(&ChatId, i64)> = chat_totals.into_iter().collect();
        match self.chat_sort {
            ChatSort::Value => {
                ranked.sort_by(|a, b| {
                    let a_usd = summary_by_id.get(a.0).and_then(|s| s.usd).unwrap_or(-1.0);
                    let b_usd = summary_by_id.get(b.0).and_then(|s| s.usd).unwrap_or(-1.0);
                    b_usd
                        .partial_cmp(&a_usd)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| b.1.cmp(&a.1))
                        .then_with(|| a.0.cmp(b.0))
                });
            }
            ChatSort::Recent | ChatSort::Tokens => {
                ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            }
        }
        ranked.truncate(MAX_PLOTTED_CHATS);

        let theme_mode = Theme::get(window).get_mode();
        let selected_id = summaries.get(selected_idx).map(|s| s.id);
        let index_by_id: HashMap<&ChatId, usize> = summaries
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id, i))
            .collect();
        let title_by_id: HashMap<&ChatId, &str> = summaries
            .iter()
            .filter_map(|s| Some((s.id, s.title?)))
            .collect();

        let mut peak_burn: i64 = 0;
        for (id, _) in &ranked {
            if let Some(buckets) = per_chat.get(id) {
                for &val in buckets.values() {
                    peak_burn = peak_burn.max(val);
                }
            }
        }
        let y_max = trend_chart::nice_ceiling(peak_burn as f64, false);
        let y_ticks: Vec<SharedString> = trend_chart::y_axis_ticks(y_max, false)
            .into_iter()
            .map(SharedString::from)
            .collect();

        let mut assigned_colors: HashMap<ChatId, Color> = HashMap::new();
        let mut legend: Vec<ChatLegendItem> = Vec::with_capacity(ranked.len());
        let mut series: Vec<trend_chart::MultiLineSeries> = Vec::with_capacity(ranked.len());

        for (slot, (id, total_tokens)) in ranked.iter().enumerate() {
            let rgb = trend_chart::chat_series_rgb(theme_mode, slot);
            let slint_color = Color::from_rgb_u8(rgb.0, rgb.1, rgb.2);
            assigned_colors.insert((*id).clone(), slint_color);

            let is_selected = selected_id.is_some_and(|sel| sel == *id);
            let chat_index = index_by_id.get(id).map(|&i| i as i32).unwrap_or(-1);
            legend.push(ChatLegendItem {
                label: short_chat_legend_label(id, title_by_id.get(id).copied(), *total_tokens)
                    .into(),
                series_color: slint_color,
                chat_index,
                selected: is_selected,
            });

            let buckets = per_chat.get(id);
            let coords: Vec<(f32, f32)> = (0..bucket_count)
                .map(|idx| {
                    let b_ms = first_bucket + idx as i64 * bucket_ms;
                    let val = buckets.and_then(|m| m.get(&b_ms)).copied().unwrap_or(0);
                    trend_chart::point_coords(idx, bucket_count, val as f64, y_max)
                })
                .collect();
            series.push(trend_chart::MultiLineSeries {
                coords,
                rgb,
                highlighted: is_selected,
            });
        }

        let stride = (bucket_count / 6).max(1);
        let mut points: Vec<ChatBurnBucket> = Vec::with_capacity(bucket_count);
        for idx in 0..bucket_count {
            let b_ms = first_bucket + idx as i64 * bucket_ms;
            let (label, full_date) =
                format_bucket_labels(b_ms, self.chat_range, idx, bucket_count, stride);
            let (x_frac, _) = trend_chart::point_coords(idx, bucket_count, 0.0, 1.0);

            let mut active_in_bucket: Vec<(&ChatId, i64)> = ranked
                .iter()
                .filter_map(|(id, _)| {
                    let val = per_chat.get(id)?.get(&b_ms).copied().unwrap_or(0);
                    (val > 0).then_some((*id, val))
                })
                .collect();
            active_in_bucket.sort_by_key(|a| std::cmp::Reverse(a.1));
            let summary = if active_in_bucket.is_empty() {
                "No token burn".to_owned()
            } else {
                active_in_bucket
                    .into_iter()
                    .take(3)
                    .map(|(id, val)| {
                        format!(
                            "{}: {}",
                            chat_name(id, title_by_id.get(id).copied()),
                            compact(val)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("  ·  ")
            };

            points.push(ChatBurnBucket {
                label: label.into(),
                full_date: full_date.into(),
                summary: summary.into(),
                x_frac,
            });
        }

        let dpr = window.window().scale_factor().max(1.0);
        let phys_w = ((self.chat_chart_size.0 as f32) * dpr).round() as u32;
        let phys_h = ((self.chat_chart_size.1 as f32) * dpr).round() as u32;
        let image = trend_chart::render_multi_line_image(&series, theme_mode, phys_w, phys_h, dpr);

        let cadence = match self.chat_range {
            TimeRange::Day => "hourly tokens",
            TimeRange::Week => "6h tokens",
            TimeRange::Month | TimeRange::All => "daily tokens",
        };
        window.set_chat_chart_subtitle(
            format!(
                "{} · {cadence} · top {} active chats (click legend or row to highlight)",
                self.chat_range.label(),
                ranked.len()
            )
            .into(),
        );
        window.set_chat_chart_legend(list(legend));
        window.set_chat_chart_image(image);
        window.set_chat_chart_points(list(points));
        window.set_chat_chart_y_ticks(list(y_ticks));

        assigned_colors
    }
}

/// Formats a compact legend label (`title (tokens)` or `client · short-id (tokens)`) so all 6 pills stay readable.
fn short_chat_legend_label(id: &ChatId, title: Option<&str>, tokens: i64) -> String {
    if let Some(title) = title.map(str::trim).filter(|s| !s.is_empty()) {
        let mut chars = title.chars();
        let short: String = chars.by_ref().take(24).collect();
        let display = if chars.next().is_some() {
            format!("{}…", short.trim_end())
        } else {
            short
        };
        return format!("{display} ({})", compact(tokens));
    }
    let raw = id.session.as_deref().unwrap_or("");
    let trimmed = raw
        .strip_prefix("rollout-")
        .and_then(|rest| rest.get(20..))
        .unwrap_or(raw);
    let short_id: String = trimmed.chars().take(8).collect();
    if short_id.is_empty() {
        format!("{} ({})", id.client, compact(tokens))
    } else {
        format!("{} · {} ({})", id.client, short_id, compact(tokens))
    }
}
