use super::{Ranking, State, compact, list};
use crate::{DemoWindow, Entry};
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;
use token_tracker_protocol::dashboard::{ChatId, ChatModel};

/// Labels a chat with its supplied session identifier, shortening timestamped rollout names.
fn chat_name(chat: &ChatId) -> String {
    let Some(id) = &chat.session else {
        return "Unidentified session".into();
    };
    if let Some(timestamp) = id.strip_prefix("rollout-").and_then(|s| s.get(..19))
        && let Ok(time) = chrono::NaiveDateTime::parse_from_str(timestamp, "%Y-%m-%dT%H-%M-%S")
    {
        let char_count = id.chars().count();
        let suffix: String = id.chars().skip(char_count.saturating_sub(8)).collect();
        return format!("{}   ·   {}", time.format("%b %d, %H:%M"), suffix);
    }
    id.clone()
}

/// Formats the API-equivalent value of the priced rows in a selection.
fn price(rows: &[&ChatModel]) -> String {
    let priced: Vec<_> = rows.iter().filter_map(|row| row.usd).collect();
    if priced.is_empty() {
        return "—".into();
    }
    format!("${:.2}", priced.iter().sum::<f64>())
}

impl State {
    /// Builds the conversation ranking or the selected conversation's model breakdown.
    pub(super) fn render_chats(&mut self, window: &DemoWindow, now: DateTime<Utc>) {
        let mut chats: BTreeMap<&ChatId, Vec<&ChatModel>> = BTreeMap::new();
        for row in &self.data.chats {
            chats.entry(&row.chat).or_default().push(row);
        }

        let selected_rows: Vec<_> = self
            .data
            .chats
            .iter()
            .filter(|row| self.chat.as_ref().is_none_or(|id| id == &row.chat))
            .collect();
        self.render_summary(window, &selected_rows, chats.len());

        let mut entries = Vec::new();
        self.chats.clear();
        if self.chat.is_some() {
            for row in selected_rows {
                let tokens = row.tokens;
                let total = tokens.total();
                let breakdown = format!(
                    "In {} · Read {} · Write {} · Out {} · Reason {}",
                    compact(tokens.input),
                    compact(tokens.cache_read),
                    compact(tokens.cache_write),
                    compact(tokens.output),
                    compact(tokens.reasoning)
                );
                entries.push((
                    total,
                    None,
                    Entry {
                        title: row.model.clone().into(),
                        subtitle: breakdown.into(),
                        client: row.provider.clone().unwrap_or_default().into(),
                        tokens: compact(total).into(),
                        cost: price(&[row]).into(),
                        share: 0.0,
                    },
                ));
            }
        } else {
            let window_days = match self.ranking {
                Ranking::Day => 1,
                Ranking::Week | Ranking::AllTime => 7,
            };
            let cutoff = (now - chrono::Duration::days(window_days))
                .timestamp_millis()
                .div_euclid(3_600_000)
                * 3_600_000;
            let mut growth = BTreeMap::new();
            for activity in &self.data.activity {
                if activity.hour_ms > cutoff {
                    *growth.entry(&activity.chat).or_insert(0i64) += activity.tokens.total();
                }
            }

            for (id, models) in chats {
                let total = match self.ranking {
                    Ranking::AllTime => models.iter().map(|row| row.tokens.total()).sum(),
                    Ranking::Day | Ranking::Week => growth.get(id).copied().unwrap_or_default(),
                };
                if self.ranking != Ranking::AllTime && total == 0 {
                    continue;
                }
                let model_names = models
                    .iter()
                    .map(|row| row.model.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                entries.push((
                    total,
                    Some(id.clone()),
                    Entry {
                        title: chat_name(id).into(),
                        subtitle: format!("{}  ·  {model_names}", id.collector).into(),
                        client: id.client.clone().into(),
                        tokens: compact(total).into(),
                        cost: price(&models).into(),
                        share: 0.0,
                    },
                ));
            }
        }

        entries.sort_by_key(|(total, ..)| std::cmp::Reverse(*total));
        let max_tokens = entries.first().map_or(1, |entry| entry.0.max(1));
        window.set_entries(list(
            entries
                .into_iter()
                .map(|(total, id, mut row)| {
                    if let Some(id) = id {
                        self.chats.push(id);
                    }
                    row.share = total as f32 / max_tokens as f32;
                    row
                })
                .collect(),
        ));
    }

    /// Displays lifetime totals and pricing for the current chat selection.
    fn render_summary(&self, window: &DemoWindow, rows: &[&ChatModel], chat_count: usize) {
        let total: i64 = rows.iter().map(|row| row.tokens.total()).sum();
        let cached: i64 = rows.iter().map(|row| row.tokens.cache_read).sum();
        let input: i64 = rows.iter().map(|row| row.tokens.input).sum();
        let messages: i64 = rows.iter().map(|row| row.messages).sum();

        window.set_heading(
            self.chat
                .as_ref()
                .map_or_else(|| "Usage overview".into(), |chat| chat_name(chat).into()),
        );
        window.set_context(
            self.chat
                .as_ref()
                .map_or_else(
                    || {
                        format!(
                            "All-time usage across {} chat groups  /  {} collector{}",
                            chat_count,
                            self.data.collectors,
                            if self.data.collectors == 1 { "" } else { "s" }
                        )
                    },
                    |chat| {
                        format!(
                            "{}  /  {}  /  Lifetime chat usage",
                            chat.collector, chat.client
                        )
                    },
                )
                .into(),
        );
        window.set_total(compact(total).into());
        window.set_count_note(format!("{} recorded messages", compact(messages)).into());
        window.set_cost(price(rows).into());
        window.set_cache(
            if cached + input > 0 {
                format!("{:.1}%", 100.0 * cached as f64 / (cached + input) as f64)
            } else {
                "—".into()
            }
            .into(),
        );
        window.set_cache_note(format!("{} cache-read tokens", compact(cached)).into());
    }
}
