use crate::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs::File;
use std::io::ErrorKind;
use std::process::{Command, Stdio};
use token_tracker_protocol::{QuotaReading, Window};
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

#[derive(Deserialize)]
struct CliUsageReport {
    provider: Option<String>,
    account: Option<CliAccount>,
    plan: Option<Value>,
    #[serde(default)]
    metrics: Vec<CliMetric>,
    freshness: Option<CliFreshness>,
}

#[derive(Deserialize)]
struct CliAccount {
    id: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct CliMetric {
    label: Option<String>,
    used_percent: Option<f64>,
    resets_at: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct CliFreshness {
    fetched_at: Option<i64>,
    stale: Option<bool>,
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
    let result = Runtime::new()?.block_on(tokscale_core::get_model_report_v2(options))?;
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
    let graph = Runtime::new()?.block_on(tokscale_core::generate_local_graph_report_v2(options))?;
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

/// Runs the optional Tokscale CLI and deserializes its JSON quota output.
fn fetch_cli_usage() -> Result<Vec<CliUsageReport>> {
    let output = Command::new("tokscale")
        .args(["usage", "--json"])
        .stderr(Stdio::inherit())
        .output()
        .map_err(|err| format!("live quota requires the optional Tokscale CLI: {err}"))?;
    if !output.status.success() {
        return Err(format!("tokscale usage exited with {}", output.status).into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

/// Fetches subscription quota readings with the account, plan, and freshness details available.
pub fn quota() -> Result<Value> {
    let readings = fetch_cli_usage()?
        .into_iter()
        .map(|row| {
            json!({
                "provider": row.provider,
                "reported_account_id": row.account.and_then(|account| account.id),
                "plan": row.plan,
                "metrics": row.metrics,
                "freshness": row.freshness
            })
        })
        .collect();
    Ok(Value::Array(readings))
}

/// Converts current Tokscale account metrics into unattributed subscription observations.
pub fn quota_readings() -> Result<Vec<QuotaReading>> {
    let reports = fetch_cli_usage()?;
    let observed_at_ms = Utc::now().timestamp_millis();
    Ok(reports
        .into_iter()
        .filter_map(|report| quota_reading(report, observed_at_ms))
        .collect())
}

/// Keeps usable percentage windows and skips accounts that Tokscale marks stale.
fn quota_reading(report: CliUsageReport, observed_at_ms: i64) -> Option<QuotaReading> {
    if report
        .freshness
        .as_ref()
        .is_some_and(|freshness| freshness.stale == Some(true))
    {
        return None;
    }

    let mut windows = Vec::new();
    let mut labels = HashSet::new();
    for metric in report.metrics {
        let Some(name) = metric.label else {
            continue;
        };
        let Some(percent) = metric.used_percent else {
            continue;
        };
        if name.is_empty() || !(0.0..=100.0).contains(&percent) || !labels.insert(name.clone()) {
            continue;
        }
        let resets_at_ms = metric
            .resets_at
            .as_deref()
            .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
            .map(|time| time.timestamp_millis());
        windows.push(Window {
            name,
            minutes: None,
            resets_at_ms,
            used_percent: percent,
        });
    }
    if windows.is_empty() {
        return None;
    }

    let source_at_ms = report
        .freshness
        .and_then(|freshness| freshness.fetched_at)
        .and_then(|seconds| seconds.checked_mul(1000))
        .unwrap_or(observed_at_ms);

    Some(QuotaReading {
        observed_at_ms,
        source_at_ms,
        provider: report.provider?,
        provider_account_id: report.account.and_then(|account| account.id),
        client: None,
        session_id: None,
        limit_id: None,
        windows,
    })
}

#[cfg(test)]
mod tests {
    use super::{CliUsageReport, quota_reading};
    use serde_json::json;

    /// Checks source timestamps, stale reports, and account attribution across generic quota windows.
    #[test]
    fn records_fresh_windows_without_inferring_a_chat() {
        let mut raw = json!({
            "provider": "example",
            "account": {"id": "account"},
            "freshness": {"fetched_at": 100, "stale": false},
            "metrics": [
                {"label": "weekly", "used_percent": 12.5, "resets_at": "1970-01-02T00:00:00Z"},
                {"label": "short", "used_percent": 0.0},
                {"label": "short", "used_percent": 0.0},
                {"label": "invalid", "used_percent": -1.0}
            ]
        });
        let report: CliUsageReport = serde_json::from_value(raw.clone()).unwrap();
        let reading = quota_reading(report, 105_000).unwrap();
        assert_eq!(reading.source_at_ms, 100_000);
        assert_eq!(reading.observed_at_ms, 105_000);
        assert_eq!(reading.provider_account_id.as_deref(), Some("account"));
        assert!(reading.client.is_none() && reading.session_id.is_none());
        assert_eq!(reading.windows.len(), 2);
        assert_eq!(reading.windows[0].resets_at_ms, Some(86_400_000));
        assert_eq!(reading.windows[1].used_percent, 0.0);

        raw["freshness"]["stale"] = json!(true);
        let stale: CliUsageReport = serde_json::from_value(raw).unwrap();
        assert!(quota_reading(stale, 105_000).is_none());
    }
}
