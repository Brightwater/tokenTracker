mod burn_chart;
pub(super) mod quota;

use self::quota::{ChatQuotaTotals, format_quota_badge, summarize_chat_quota};

use super::{
    ChatSort, State,
    buckets::{ChatSummary, build_chat_summaries},
    cache_rate_text, chat_name, compact, format_usd, list, relative_time, token_split_text,
};
use crate::{AppWindow, ChatListRow, ChatModelDetail};
use chrono::{DateTime, Utc};
use slint::Color;
use std::collections::HashMap;
use token_tracker_protocol::dashboard::ChatId;

impl State {
    /// Populates the Chat Token Burn chart, the Chats master list, and the selected detail pane.
    pub(super) fn render_chats(&mut self, window: &AppWindow, now: DateTime<Utc>) {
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
        window.set_chat_chart_show_usage(self.chat_chart_show_usage);

        let chat_colors = self.render_chat_burn_chart(window, &summaries, selected_idx, now);
        let chat_quota = summarize_chat_quota(&self.data.estimates);
        let selected = summaries.get(selected_idx);
        let selected_quota = selected.and_then(|s| chat_quota.get(s.id));
        render_chat_list(window, &summaries, &chat_colors, &chat_quota, now);
        render_chat_detail(window, selected, &chat_colors, now);
        self.render_chat_quota_chart(window, selected, selected_quota, now);
    }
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

/// Populates the left-hand conversation list rows with chart color dots, quota burn badges, and live activity tags.
fn render_chat_list(
    window: &AppWindow,
    summaries: &[ChatSummary<'_>],
    chat_colors: &HashMap<ChatId, Color>,
    chat_quota: &HashMap<&ChatId, ChatQuotaTotals>,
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
            let color = chat_colors.get(s.id).copied();
            let quota_burn = chat_quota
                .get(s.id)
                .map(format_quota_badge)
                .unwrap_or_default();
            ChatListRow {
                title: chat_name(s.id, s.title).into(),
                collector: s.id.collector.clone().into(),
                client: s.id.client.clone().into(),
                models: s.models_joined.clone().into(),
                last_active: relative_time(s.last_active_ms, now).into(),
                tokens: compact(s.tokens.total()).into(),
                usd: format_usd(s.usd).into(),
                quota_burn: quota_burn.into(),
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
    window: &AppWindow,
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
