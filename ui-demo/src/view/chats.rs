use super::{
    ChatSort, State, TimeRange, add_tokens, cache_rate_text, chat_name, compact, format_usd, list,
    relative_time, token_split_text, trend_chart,
};
use crate::{ChatBurnBucket, ChatLegendItem, ChatListRow, ChatModelDetail, DemoWindow, Theme};
use chrono::{DateTime, Local, TimeZone, Utc};
use slint::{Color, ComponentHandle, Global, SharedString};
use std::collections::{BTreeMap, HashMap};
use token_tracker_protocol::{
    Tokens,
    dashboard::{ChatId, ChatModel},
};

/// Chats updated within this window are shown with a live status badge on the Chats page.
const ACTIVE_CHAT_WINDOW_MS: i64 = 5 * 60 * 1000;

/// Maximum number of individual chats plotted simultaneously on the Chat Token Burn chart.
const MAX_PLOTTED_CHATS: usize = 6;

/// Aggregated per-chat summary used for sorting and rendering the master list.
struct ChatSummary<'a> {
    id: &'a ChatId,
    rows: Vec<&'a ChatModel>,
    last_active_ms: i64,
    tokens: Tokens,
    usd: Option<f64>,
    messages: i64,
    activity: Option<&'a str>,
    is_live: bool,
}

impl State {
    /// Populates the Chat Token Burn chart, the Chats master list, and the selected detail pane.
    pub(super) fn render_chats(&mut self, window: &DemoWindow, now: DateTime<Utc>) {
        let now_ms = now.timestamp_millis();
        let mut grouped: BTreeMap<&ChatId, Vec<&ChatModel>> = BTreeMap::new();
        for row in &self.data.chats {
            grouped.entry(&row.chat).or_default().push(row);
        }

        let mut activity_last: BTreeMap<&ChatId, i64> = BTreeMap::new();
        for act in &self.data.activity {
            activity_last
                .entry(&act.chat)
                .and_modify(|ts| *ts = (*ts).max(act.hour_ms))
                .or_insert(act.hour_ms);
        }

        let mut summaries: Vec<ChatSummary<'_>> = grouped
            .into_iter()
            .map(|(id, rows)| {
                let mut last_active_ms = activity_last.get(id).copied().unwrap_or(0);
                let mut tokens = Tokens::default();
                let mut usd_sum = 0.0;
                let mut has_usd = false;
                let mut messages = 0;
                let mut latest_activity: Option<(i64, &str)> = None;
                for row in &rows {
                    last_active_ms = last_active_ms.max(row.last_active_at_ms);
                    tokens = add_tokens(tokens, row.tokens);
                    if let Some(cost) = row.usd {
                        usd_sum += cost;
                        has_usd = true;
                    }
                    messages += row.messages;
                    if let Some(act) = row.activity.as_deref()
                        && latest_activity
                            .is_none_or(|(prev_ts, _)| row.last_active_at_ms >= prev_ts)
                    {
                        latest_activity = Some((row.last_active_at_ms, act));
                    }
                }
                let is_live = last_active_ms > 0
                    && now_ms.saturating_sub(last_active_ms) <= ACTIVE_CHAT_WINDOW_MS;
                ChatSummary {
                    id,
                    rows,
                    last_active_ms,
                    tokens,
                    usd: has_usd.then_some(usd_sum),
                    messages,
                    activity: latest_activity.map(|(_, status)| status),
                    is_live,
                }
            })
            .collect();

        match self.chat_sort {
            ChatSort::Recent => {
                summaries.sort_by(|a, b| {
                    b.last_active_ms
                        .cmp(&a.last_active_ms)
                        .then_with(|| b.tokens.total().cmp(&a.tokens.total()))
                });
            }
            ChatSort::Tokens => {
                summaries.sort_by(|a, b| {
                    b.tokens
                        .total()
                        .cmp(&a.tokens.total())
                        .then_with(|| b.last_active_ms.cmp(&a.last_active_ms))
                });
            }
            ChatSort::Value => {
                summaries.sort_by(|a, b| {
                    b.usd
                        .unwrap_or(-1.0)
                        .partial_cmp(&a.usd.unwrap_or(-1.0))
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| b.last_active_ms.cmp(&a.last_active_ms))
                });
            }
        }

        self.ordered_chats = summaries.iter().map(|s| s.id.clone()).collect();

        // Keep selection stable across refreshes, defaulting to the first (most recent) chat.
        let selected_idx = self
            .selected_chat
            .as_ref()
            .and_then(|sel| summaries.iter().position(|s| s.id == sel))
            .unwrap_or(0);
        if let Some(first) = summaries.get(selected_idx) {
            self.selected_chat = Some(first.id.clone());
        } else {
            self.selected_chat = None;
        }
        window.set_chat_selected_index(selected_idx as i32);
        window.set_chat_chart_range(self.chat_range.to_index());

        // Render the multi-chat token burn chart and collect color assignments for plotted chats.
        let chat_colors = self.render_chat_burn_chart(window, &summaries, selected_idx, now);

        let max_tokens = summaries
            .iter()
            .map(|s| s.tokens.total())
            .max()
            .unwrap_or(1)
            .max(1) as f32;

        let rows: Vec<ChatListRow> = summaries
            .iter()
            .map(|s| {
                let mut model_names: Vec<&str> = Vec::new();
                for r in &s.rows {
                    if !model_names.contains(&r.model.as_str()) {
                        model_names.push(r.model.as_str());
                    }
                }
                let color = chat_colors.get(s.id).copied();
                ChatListRow {
                    title: chat_name(s.id).into(),
                    collector: s.id.collector.clone().into(),
                    client: s.id.client.clone().into(),
                    models: model_names.join(", ").into(),
                    last_active: relative_time(s.last_active_ms, now).into(),
                    tokens: compact(s.tokens.total()).into(),
                    usd: format_usd(s.usd).into(),
                    share: (s.tokens.total() as f32 / max_tokens).clamp(0.0, 1.0),
                    has_color: color.is_some(),
                    series_color: color.unwrap_or_default(),
                    is_live: s.is_live,
                    activity: s.activity.unwrap_or("").into(),
                }
            })
            .collect();
        window.set_chat_rows(list(rows));

        // Populate detail pane for the selected chat.
        if let Some(sel) = summaries.get(selected_idx) {
            let sel_color = chat_colors.get(sel.id).copied();
            window.set_chat_detail_title(chat_name(sel.id).into());
            window.set_chat_detail_subtitle(
                format!(
                    "{} · {} · Last active {}",
                    sel.id.collector,
                    sel.id.client,
                    relative_time(sel.last_active_ms, now)
                )
                .into(),
            );
            window.set_chat_detail_has_color(sel_color.is_some());
            window.set_chat_detail_series_color(sel_color.unwrap_or_default());
            window.set_chat_detail_is_live(sel.is_live);
            window.set_chat_detail_activity(sel.activity.unwrap_or("").into());
            window.set_chat_detail_tokens(compact(sel.tokens.total()).into());
            window.set_chat_detail_tokens_note(token_split_text(sel.tokens).into());
            window.set_chat_detail_usd(format_usd(sel.usd).into());
            window.set_chat_detail_messages(compact(sel.messages).into());
            window.set_chat_detail_cache(cache_rate_text(sel.tokens).into());
            window.set_chat_detail_cache_note(
                format!(
                    "{} read · {} write",
                    compact(sel.tokens.cache_read),
                    compact(sel.tokens.cache_write)
                )
                .into(),
            );

            let mut model_rows = sel.rows.clone();
            model_rows.sort_by_key(|r| std::cmp::Reverse(r.tokens.total()));
            let peak = model_rows
                .first()
                .map(|r| r.tokens.total().max(1))
                .unwrap_or(1) as f32;

            let details: Vec<ChatModelDetail> = model_rows
                .into_iter()
                .map(|row| {
                    let t = row.tokens;
                    let breakdown = format!(
                        "In {} · Read {} · Write {} · Out {} · Reason {}",
                        compact(t.input),
                        compact(t.cache_read),
                        compact(t.cache_write),
                        compact(t.output),
                        compact(t.reasoning),
                    );
                    ChatModelDetail {
                        model: row.model.clone().into(),
                        provider: row.provider.clone().unwrap_or_default().into(),
                        breakdown: breakdown.into(),
                        tokens: compact(t.total()).into(),
                        usd: format_usd(row.usd).into(),
                        share: (t.total() as f32 / peak).clamp(0.0, 1.0),
                    }
                })
                .collect();
            window.set_chat_detail_models(list(details));
        } else {
            window.set_chat_detail_title("No chats recorded".into());
            window.set_chat_detail_subtitle("".into());
            window.set_chat_detail_has_color(false);
            window.set_chat_detail_series_color(Color::default());
            window.set_chat_detail_is_live(false);
            window.set_chat_detail_activity("".into());
            window.set_chat_detail_tokens("0".into());
            window.set_chat_detail_tokens_note("".into());
            window.set_chat_detail_usd("—".into());
            window.set_chat_detail_messages("0".into());
            window.set_chat_detail_cache("—".into());
            window.set_chat_detail_cache_note("".into());
            window.set_chat_detail_models(list(Vec::new()));
        }
    }

    /// Builds and renders the multi-chat token burn chart, returning each plotted chat's assigned color.
    fn render_chat_burn_chart(
        &self,
        window: &DemoWindow,
        summaries: &[ChatSummary<'_>],
        selected_idx: usize,
        now: DateTime<Utc>,
    ) -> HashMap<ChatId, Color> {
        let (bucket_ms, bucket_count, cutoff_ms) = chat_bucket_spec(self.chat_range, now);
        let current_bucket = now.timestamp_millis().div_euclid(bucket_ms) * bucket_ms;
        let first_bucket = current_bucket - (bucket_count as i64 - 1) * bucket_ms;

        // Accumulate per-chat token burn into time buckets from live hourly activity.
        let mut per_chat: HashMap<&ChatId, HashMap<i64, i64>> = HashMap::new();
        let mut chat_totals: HashMap<&ChatId, i64> = HashMap::new();
        let mut has_activity_history: std::collections::HashSet<&ChatId> =
            std::collections::HashSet::new();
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
        // Never restrict the chart to Most Recent, or 7d/30d would only plot today's chats.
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

        // Find the peak single-bucket token burn across all plotted chats for a shared Y-axis.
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
                label: short_chat_legend_label(id, *total_tokens).into(),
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
                format_chat_bucket_labels(b_ms, self.chat_range, idx, bucket_count, stride);
            let (x_frac, _) = trend_chart::point_coords(idx, bucket_count, 0.0, 1.0);

            // Summarize the top active chats in this bucket for the hover readout.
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
                    .map(|(id, val)| format!("{}: {}", chat_name(id), compact(val)))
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

/// Formats a compact legend label (`client · short-id (tokens)`) so all 6 pills stay readable.
fn short_chat_legend_label(id: &ChatId, tokens: i64) -> String {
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

/// Returns `(bucket_size_ms, bucket_count, cutoff_ms)` for the Chat Token Burn chart range.
fn chat_bucket_spec(range: TimeRange, now: DateTime<Utc>) -> (i64, usize, i64) {
    const HOUR_MS: i64 = 3_600_000;
    let now_ms = now.timestamp_millis();
    match range {
        TimeRange::Day => (HOUR_MS, 24, now_ms - 24 * HOUR_MS),
        TimeRange::Week => (6 * HOUR_MS, 28, now_ms - 7 * 24 * HOUR_MS),
        TimeRange::Month | TimeRange::All => (24 * HOUR_MS, 30, now_ms - 30 * 24 * HOUR_MS),
    }
}

/// Formats sparse X-axis tick labels and full hover timestamps for one chat burn bucket.
fn format_chat_bucket_labels(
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
