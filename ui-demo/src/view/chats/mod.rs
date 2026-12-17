mod burn_chart;

use super::{
    ACTIVE_CHAT_WINDOW_MS, ChatSort, State, add_tokens, cache_rate_text, chat_name, compact,
    format_usd, list, relative_time, token_split_text,
};
use crate::{ChatListRow, ChatModelDetail, DemoWindow};
use chrono::{DateTime, Utc};
use slint::Color;
use std::collections::{BTreeMap, HashMap};
use token_tracker_protocol::{
    Tokens,
    dashboard::{ChatId, ChatModel, Dashboard},
};

/// Aggregated per-chat summary used for sorting, charting, and rendering the master list.
pub(super) struct ChatSummary<'a> {
    pub(super) id: &'a ChatId,
    pub(super) title: Option<&'a str>,
    pub(super) rows: Vec<&'a ChatModel>,
    pub(super) last_active_ms: i64,
    pub(super) tokens: Tokens,
    pub(super) usd: Option<f64>,
    pub(super) messages: i64,
    pub(super) activity: Option<&'a str>,
    pub(super) is_live: bool,
}

impl State {
    /// Populates the Chat Token Burn chart, the Chats master list, and the selected detail pane.
    pub(super) fn render_chats(&mut self, window: &DemoWindow, now: DateTime<Utc>) {
        let mut summaries = build_chat_summaries(&self.data, now);
        sort_chat_summaries(&mut summaries, self.chat_sort);
        self.ordered_chats = summaries.iter().map(|s| s.id.clone()).collect();

        // Keep selection stable across refreshes, defaulting to the first chat.
        let selected_idx = self
            .selected_chat
            .as_ref()
            .and_then(|sel| summaries.iter().position(|s| s.id == sel))
            .unwrap_or(0);
        self.selected_chat = summaries.get(selected_idx).map(|s| s.id.clone());

        window.set_chat_selected_index(selected_idx as i32);
        window.set_chat_chart_range(self.chat_range.to_index());

        let chat_colors = self.render_chat_burn_chart(window, &summaries, selected_idx, now);
        render_chat_list(window, &summaries, &chat_colors, now);
        render_chat_detail(window, summaries.get(selected_idx), &chat_colors, now);
    }
}

/// Groups per-model chat rows by `ChatId` and computes live activity flags and totals.
fn build_chat_summaries(data: &Dashboard, now: DateTime<Utc>) -> Vec<ChatSummary<'_>> {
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

/// Orders chat summaries according to the user's selected master-list sort mode.
fn sort_chat_summaries(summaries: &mut [ChatSummary<'_>], sort: ChatSort) {
    match sort {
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
}

/// Populates the left-hand conversation list rows with chart color dots and live activity tags.
fn render_chat_list(
    window: &DemoWindow,
    summaries: &[ChatSummary<'_>],
    chat_colors: &HashMap<ChatId, Color>,
    now: DateTime<Utc>,
) {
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
                title: chat_name(s.id, s.title).into(),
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
}

/// Populates the right-hand detail pane for the selected chat, or clears it when no chats exist.
fn render_chat_detail(
    window: &DemoWindow,
    selected: Option<&ChatSummary<'_>>,
    chat_colors: &HashMap<ChatId, Color>,
    now: DateTime<Utc>,
) {
    let Some(sel) = selected else {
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
        return;
    };

    let sel_color = chat_colors.get(sel.id).copied();
    window.set_chat_detail_title(chat_name(sel.id, sel.title).into());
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
}
