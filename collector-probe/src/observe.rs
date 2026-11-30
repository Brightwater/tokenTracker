use crate::{Result, tokscale};
use chrono::Utc;
use token_tracker_protocol::{ChatTotal, Event, ModelUsage, Resume, Tokens};
use tokio::runtime::Runtime;
use tokscale_core::{BucketTimezone, GroupBy};

/// Emits changed chat totals and missing completed days from Tokscale reports.
pub fn scan(
    runtime: &Runtime,
    remote: &Resume,
    emit: &mut impl FnMut(Event) -> Result<()>,
) -> Result<()> {
    let now = Utc::now().timestamp_millis();
    let scanner_settings = tokscale::load_scanner_settings()?;

    let chat_options = tokscale::report_options(GroupBy::ClientSession, scanner_settings.clone());
    let chats = runtime.block_on(tokscale_core::get_model_report_v2(chat_options))?;

    let today = BucketTimezone::from_scanner_settings(&scanner_settings)
        .today()
        .to_string();
    let daily_options = tokscale::report_options(GroupBy::default(), scanner_settings);
    let graph = runtime.block_on(tokscale_core::generate_local_graph_report_v2(daily_options))?;

    for row in chats.report.entries {
        let usage = ModelUsage {
            client: row.client,
            model: row.model,
            provider: non_empty(row.provider),
            tokens: Tokens {
                input: row.input,
                output: row.output,
                cache_read: row.cache_read,
                cache_write: row.cache_write,
                reasoning: row.reasoning,
            },
            message_count: i64::from(row.message_count),
            estimated_cost_usd: Some(row.cost),
        };
        let total = ChatTotal {
            client: usage.client.clone(),
            session_id: row.session_id.clone(),
            model: usage.model.clone(),
            provider: usage.provider.clone(),
            tokens: usage.tokens,
            message_count: usage.message_count,
        };
        if !remote.chats.contains(&total) {
            emit(Event::Chat {
                observed_at_ms: now,
                session_id: row.session_id,
                account: None,
                usage,
            })?;
        }
    }

    for day in graph.contributions {
        if day.date >= today || day.clients.is_empty() || remote.completed_days.contains(&day.date)
        {
            continue;
        }
        let cost_is_complete = graph
            .incomplete_cost_dates
            .contains(&day.date)
            .then_some(false);
        let rows = day
            .clients
            .into_iter()
            .map(|row| ModelUsage {
                client: row.client,
                model: row.model_id,
                provider: non_empty(row.provider_id),
                tokens: Tokens {
                    input: row.tokens.input,
                    output: row.tokens.output,
                    cache_read: row.tokens.cache_read,
                    cache_write: row.tokens.cache_write,
                    reasoning: row.tokens.reasoning,
                },
                message_count: i64::from(row.messages),
                estimated_cost_usd: Some(row.cost),
            })
            .collect();
        emit(Event::Day {
            observed_at_ms: now,
            date: day.date,
            cost_is_complete,
            rows,
        })?;
    }
    Ok(())
}

/// Drops empty provider strings so missing providers stay consistently `None`.
fn non_empty(value: String) -> Option<String> {
    if value.is_empty() { None } else { Some(value) }
}
