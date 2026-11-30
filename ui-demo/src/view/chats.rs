use super::{
    ChatSort, State, add_tokens, cache_rate_text, chat_name, compact, format_usd, list,
    relative_time, token_split_text,
};
use crate::{ChatListRow, ChatModelDetail, DemoWindow};
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;
use token_tracker_protocol::{
    Tokens,
    dashboard::{ChatId, ChatModel},
};

/// Aggregated per-chat summary used for sorting and rendering the master list.
struct ChatSummary<'a> {
    id: &'a ChatId,
    rows: Vec<&'a ChatModel>,
    last_active_ms: i64,
    tokens: Tokens,
    usd: Option<f64>,
    messages: i64,
}

impl State {
    /// Populates the Chats master list (most recently used first by default) and the selected detail pane.
    pub(super) fn render_chats(&mut self, window: &DemoWindow, now: DateTime<Utc>) {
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
                for row in &rows {
                    last_active_ms = last_active_ms.max(row.last_active_at_ms);
                    tokens = add_tokens(tokens, row.tokens);
                    if let Some(cost) = row.usd {
                        usd_sum += cost;
                        has_usd = true;
                    }
                    messages += row.messages;
                }
                ChatSummary {
                    id,
                    rows,
                    last_active_ms,
                    tokens,
                    usd: has_usd.then_some(usd_sum),
                    messages,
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
                ChatListRow {
                    title: chat_name(s.id).into(),
                    collector: s.id.collector.clone().into(),
                    client: s.id.client.clone().into(),
                    models: model_names.join(", ").into(),
                    last_active: relative_time(s.last_active_ms, now).into(),
                    tokens: compact(s.tokens.total()).into(),
                    usd: format_usd(s.usd).into(),
                    share: (s.tokens.total() as f32 / max_tokens).clamp(0.0, 1.0),
                }
            })
            .collect();
        window.set_chat_rows(list(rows));

        // Populate detail pane for the selected chat.
        if let Some(sel) = summaries.get(selected_idx) {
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
            window.set_chat_detail_tokens("0".into());
            window.set_chat_detail_tokens_note("".into());
            window.set_chat_detail_usd("—".into());
            window.set_chat_detail_messages("0".into());
            window.set_chat_detail_cache("—".into());
            window.set_chat_detail_cache_note("".into());
            window.set_chat_detail_models(list(Vec::new()));
        }
    }
}
