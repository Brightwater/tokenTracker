use crate::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::File;
use std::io::ErrorKind;
use tokio::runtime::Runtime;
use tokscale_core::{
    GroupBy, ModelAliasMap, ReportOptions, TokenBreakdown, scanner::ScannerSettings,
};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LocalSettings {
    scanner: ScannerSettings,
    model_aliases: ModelAliasMap,
}

/// Builds a single-threaded Tokio runtime to avoid spawning idle worker threads.
pub(crate) fn current_thread_runtime() -> Result<Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread().build()?)
}

/// Loads local Tokscale settings, enables offline mode, and registers global model aliases.
pub(crate) fn load_scanner_settings() -> Result<ScannerSettings> {
    tokscale_core::network::go_offline();
    let path = tokscale_core::paths::get_config_dir().join("settings.json");
    let settings: LocalSettings = match File::open(&path) {
        Ok(file) => serde_json::from_reader(file)?,
        Err(err) if err.kind() == ErrorKind::NotFound => LocalSettings::default(),
        Err(err) => return Err(err.into()),
    };
    tokscale_core::model_alias::set_global(&settings.model_aliases);
    let model_names = tokscale_core::opencode_model_name::load_for_home(None);
    tokscale_core::opencode_model_name::set_global(model_names);
    Ok(settings.scanner)
}

/// Builds offline report options for a specific grouping strategy and preloaded scanner settings.
pub(crate) fn report_options(
    group_by: GroupBy,
    scanner_settings: ScannerSettings,
) -> ReportOptions {
    ReportOptions {
        group_by,
        use_env_roots: true,
        scanner_settings,
        ..ReportOptions::default()
    }
}

/// Formats the token categories shared by chat and daily JSON reports.
fn token_counts(tokens: &TokenBreakdown) -> Value {
    json!({
        "input": tokens.input,
        "output": tokens.output,
        "cacheRead": tokens.cache_read,
        "cacheWrite": tokens.cache_write,
        "reasoning": tokens.reasoning
    })
}

/// Formats one chat/model row and includes the native session ID when available.
fn chat_row(row: &tokscale_core::ModelUsage) -> Value {
    let mut entry = json!({
        "client": row.client,
        "mergedClients": row.merged_clients,
        "model": row.model,
        "provider": row.provider,
        "input": row.input,
        "output": row.output,
        "cacheRead": row.cache_read,
        "cacheWrite": row.cache_write,
        "reasoning": row.reasoning,
        "messageCount": row.message_count,
        "cost": row.cost,
        "performance": row.performance
    });
    if let Some(id) = &row.session_id {
        entry["sessionId"] = json!(id);
    }
    entry
}

/// Returns cumulative usage grouped by client, chat, and model across all detected clients.
pub fn chats() -> Result<Value> {
    let options = report_options(GroupBy::ClientSession, load_scanner_settings()?);
    let result = current_thread_runtime()?.block_on(tokscale_core::get_model_report_v2(options))?;
    let report = result.report;
    let entries: Vec<_> = report.entries.iter().map(chat_row).collect();
    let mut undated = token_counts(&result.undated_tokens);
    undated["cacheWrite1h"] = json!(result.undated_tokens.cache_write_1h);

    let mut output = json!({
        "groupBy": GroupBy::ClientSession.to_string(),
        "entries": entries,
        "totalInput": report.total_input,
        "totalOutput": report.total_output,
        "totalCacheRead": report.total_cache_read,
        "totalCacheWrite": report.total_cache_write,
        "totalMessages": report.total_messages,
        "totalCost": report.total_cost,
        "processingTimeMs": report.processing_time_ms,
        "undatedTokens": undated
    });
    if let Some(coverage) = result.claude_desktop_cache {
        output["claudeDesktopCache"] = json!(coverage);
    }
    Ok(output)
}

/// Returns daily usage totals and their per-model breakdown from the local Tokscale history.
pub fn daily() -> Result<Value> {
    let options = report_options(GroupBy::default(), load_scanner_settings()?);
    let graph = current_thread_runtime()?
        .block_on(tokscale_core::generate_local_graph_report_v2(options))?;
    let mut days = Vec::new();
    for day in graph.contributions {
        let mut clients = Vec::new();
        for row in day.clients {
            let mut client = json!({
                "client": row.client,
                "modelId": row.model_id,
                "tokens": token_counts(&row.tokens),
                "cost": row.cost,
                "messages": row.messages,
            });
            if !row.provider_id.is_empty() {
                client["providerId"] = json!(row.provider_id);
            }
            if let Some(provenance) = row.cost_provenance {
                client["costProvenance"] = json!(provenance);
            }
            clients.push(client);
        }

        let mut entry = json!({
            "date": day.date,
            "totals": day.totals,
            "intensity": day.intensity,
            "tokenBreakdown": token_counts(&day.token_breakdown),
            "clients": clients
        });
        if graph.incomplete_cost_dates.contains(&day.date) {
            entry["totals"]["costIsComplete"] = json!(false);
        }
        if let Some(active) = day.active_time_ms {
            entry["activeTimeMs"] = json!(active);
        }
        days.push(entry);
    }
    Ok(Value::Array(days))
}
