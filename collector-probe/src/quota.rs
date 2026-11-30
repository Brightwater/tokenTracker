use crate::Result;
use chrono::{DateTime, Utc};
use reqwest::blocking::Client;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};
use token_tracker_protocol::{QuotaReading, Window};
use tracing::warn;

const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const GOOGLE_LOAD_ASSIST_URL: &str =
    "https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist";
const GOOGLE_QUOTA_URL: &str = "https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota";

const FIVE_HOUR_MINUTES: i64 = 5 * 60;
const WEEK_MINUTES: i64 = 7 * 24 * 60;

/// Fetches live quota readings from all locally authenticated providers without shelling out to a CLI.
pub fn fetch_all(client: &Client) -> Vec<QuotaReading> {
    let now_ms = Utc::now().timestamp_millis();
    let mut readings = Vec::new();

    match fetch_codex(client, now_ms) {
        Ok(Some(reading)) => readings.push(reading),
        Ok(None) => {}
        Err(err) => warn!(provider = "codex", error = %err, "skipping quota sample"),
    }

    match fetch_claude(client, now_ms) {
        Ok(mut batch) => readings.append(&mut batch),
        Err(err) => warn!(provider = "anthropic", error = %err, "skipping quota sample"),
    }

    match fetch_google(client, now_ms) {
        Ok(mut batch) => readings.append(&mut batch),
        Err(err) => warn!(provider = "google", error = %err, "skipping quota sample"),
    }

    readings
}

/// Builds a standalone HTTP client and returns all native quota readings for the `quota` subcommand.
pub fn fetch_all_standalone() -> Result<Vec<QuotaReading>> {
    let client = Client::builder().timeout(Duration::from_secs(15)).build()?;
    Ok(fetch_all(&client))
}

#[derive(Deserialize)]
struct CodexAuthFile {
    tokens: Option<CodexTokens>,
    access_token: Option<String>,
    account_id: Option<String>,
}

#[derive(Deserialize)]
struct CodexTokens {
    access_token: Option<String>,
    account_id: Option<String>,
}

#[derive(Deserialize)]
struct CodexUsageResponse {
    rate_limit: Option<CodexRateLimit>,
}

#[derive(Deserialize)]
struct CodexRateLimit {
    primary_window: Option<CodexWindow>,
    secondary_window: Option<CodexWindow>,
}

#[derive(Deserialize)]
struct CodexWindow {
    used_percent: Option<f64>,
    limit_window_seconds: Option<i64>,
    reset_at: Option<i64>,
}

/// Reads local Codex OAuth credentials and fetches ChatGPT/Codex usage windows.
fn fetch_codex(client: &Client, now_ms: i64) -> Result<Option<QuotaReading>> {
    let Some(path) = codex_auth_path() else {
        return Ok(None);
    };
    let Some(content) = read_optional_file(&path)? else {
        return Ok(None);
    };
    let auth: CodexAuthFile = serde_json::from_str(&content)?;
    let (token, account_id) = match auth.tokens {
        Some(tokens) => (
            tokens.access_token.or(auth.access_token),
            tokens.account_id.or(auth.account_id),
        ),
        None => (auth.access_token, auth.account_id),
    };
    let Some(token) = token.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let account_id = account_id.filter(|value| !value.is_empty());

    let mut request = client
        .get(CODEX_USAGE_URL)
        .bearer_auth(token)
        .header("User-Agent", "codex-cli");
    if let Some(ref account) = account_id {
        request = request.header("ChatGPT-Account-Id", account);
    }

    let response: CodexUsageResponse = request.send()?.error_for_status()?.json()?;
    Ok(parse_codex_usage(response, account_id, now_ms))
}

/// Converts a Codex `wham/usage` payload into a normalized `QuotaReading`.
fn parse_codex_usage(
    response: CodexUsageResponse,
    account_id: Option<String>,
    now_ms: i64,
) -> Option<QuotaReading> {
    let rate_limit = response.rate_limit?;
    let mut windows = Vec::new();

    if let Some(primary) = rate_limit.primary_window
        && let Some(window) = codex_window(primary, "primary")
    {
        windows.push(window);
    }
    if let Some(secondary) = rate_limit.secondary_window
        && let Some(window) = codex_window(secondary, "secondary")
    {
        windows.push(window);
    }
    if windows.is_empty() {
        return None;
    }

    Some(QuotaReading {
        observed_at_ms: now_ms,
        source_at_ms: now_ms,
        provider: "codex".into(),
        provider_account_id: account_id,
        client: Some("codex".into()),
        session_id: None,
        limit_id: None,
        windows,
    })
}

/// Maps one Codex rolling window into a protocol `Window` with a readable name.
fn codex_window(raw: CodexWindow, fallback_name: &str) -> Option<Window> {
    let used_percent = raw.used_percent?;
    if !used_percent.is_finite() || !(0.0..=100.0).contains(&used_percent) {
        return None;
    }
    let minutes = raw.limit_window_seconds.and_then(|secs| {
        let mins = secs / 60;
        (mins > 0).then_some(mins)
    });
    let name = match minutes {
        Some(FIVE_HOUR_MINUTES) => "5h".to_owned(),
        Some(WEEK_MINUTES) => "weekly".to_owned(),
        Some(mins) if mins % 60 == 0 => format!("{}h", mins / 60),
        Some(mins) => format!("{mins}m"),
        None => fallback_name.to_owned(),
    };
    let resets_at_ms = raw.reset_at.and_then(|secs| secs.checked_mul(1000));
    Some(Window {
        name,
        minutes,
        resets_at_ms,
        used_percent,
    })
}

#[derive(Deserialize)]
struct ClaudeCredentialsFile {
    #[serde(rename = "claudeAiOauth")]
    claude_ai_oauth: Option<ClaudeOAuth>,
}

#[derive(Deserialize)]
struct ClaudeOAuth {
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
    #[serde(rename = "expiresAt")]
    expires_at: Option<i64>,
}

#[derive(Deserialize)]
struct ClaudeUsageResponse {
    five_hour: Option<ClaudeWindow>,
    seven_day: Option<ClaudeWindow>,
    seven_day_opus: Option<ClaudeWindow>,
    seven_day_sonnet: Option<ClaudeWindow>,
}

#[derive(Deserialize)]
struct ClaudeWindow {
    utilization: Option<f64>,
    resets_at: Option<String>,
}

/// Reads local Claude Code OAuth credentials and fetches Anthropic rolling usage windows.
fn fetch_claude(client: &Client, now_ms: i64) -> Result<Vec<QuotaReading>> {
    let Some(path) = claude_credentials_path() else {
        return Ok(Vec::new());
    };
    let Some(content) = read_optional_file(&path)? else {
        return Ok(Vec::new());
    };
    let creds: ClaudeCredentialsFile = serde_json::from_str(&content)?;
    let Some(oauth) = creds.claude_ai_oauth else {
        return Ok(Vec::new());
    };
    if oauth.expires_at.is_some_and(|exp| exp <= now_ms) {
        return Err("Claude Code OAuth token is expired".into());
    }
    let Some(token) = oauth.access_token.filter(|value| !value.is_empty()) else {
        return Ok(Vec::new());
    };

    let response: ClaudeUsageResponse = client
        .get(CLAUDE_USAGE_URL)
        .bearer_auth(token)
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", "claude-code/1.0")
        .header("Content-Type", "application/json")
        .send()?
        .error_for_status()?
        .json()?;

    Ok(parse_claude_usage(response, now_ms))
}

/// Converts an Anthropic OAuth usage response into overall and model-specific `QuotaReading`s.
fn parse_claude_usage(response: ClaudeUsageResponse, now_ms: i64) -> Vec<QuotaReading> {
    let mut readings = Vec::new();
    let mut primary_windows = Vec::new();

    if let Some(window) = response
        .five_hour
        .and_then(|raw| claude_window(raw, "5h", FIVE_HOUR_MINUTES))
    {
        primary_windows.push(window);
    }
    if let Some(window) = response
        .seven_day
        .and_then(|raw| claude_window(raw, "weekly", WEEK_MINUTES))
    {
        primary_windows.push(window);
    }
    if !primary_windows.is_empty() {
        readings.push(QuotaReading {
            observed_at_ms: now_ms,
            source_at_ms: now_ms,
            provider: "anthropic".into(),
            provider_account_id: None,
            client: Some("claude-code".into()),
            session_id: None,
            limit_id: None,
            windows: primary_windows,
        });
    }

    for (limit_name, raw_window) in [
        ("opus", response.seven_day_opus),
        ("sonnet", response.seven_day_sonnet),
    ] {
        if let Some(window) = raw_window.and_then(|raw| claude_window(raw, "weekly", WEEK_MINUTES))
        {
            readings.push(QuotaReading {
                observed_at_ms: now_ms,
                source_at_ms: now_ms,
                provider: "anthropic".into(),
                provider_account_id: None,
                client: Some("claude-code".into()),
                session_id: None,
                limit_id: Some(limit_name.into()),
                windows: vec![window],
            });
        }
    }

    readings
}

/// Maps one Claude Code utilization window into a protocol `Window`.
fn claude_window(raw: ClaudeWindow, name: &str, minutes: i64) -> Option<Window> {
    let used_percent = raw.utilization?;
    if !used_percent.is_finite() || !(0.0..=100.0).contains(&used_percent) {
        return None;
    }
    let resets_at_ms = raw.resets_at.as_deref().and_then(parse_rfc3339_ms);
    Some(Window {
        name: name.to_owned(),
        minutes: Some(minutes),
        resets_at_ms,
        used_percent,
    })
}

#[derive(Deserialize)]
struct GoogleOAuthFile {
    access_token: Option<String>,
    expiry_date: Option<i64>,
}

#[derive(Deserialize)]
struct GoogleLoadAssistResponse {
    #[serde(rename = "cloudaicompanionProject")]
    project: Option<String>,
}

#[derive(Deserialize)]
struct GoogleQuotaResponse {
    #[serde(default)]
    buckets: Vec<GoogleQuotaBucket>,
}

#[derive(Deserialize)]
struct GoogleQuotaBucket {
    #[serde(rename = "modelId")]
    model_id: Option<String>,
    #[serde(rename = "remainingFraction")]
    remaining_fraction: Option<f64>,
    #[serde(rename = "resetTime")]
    reset_time: Option<String>,
}

/// Reads local Gemini CLI / Google OAuth credentials and fetches Code Assist quota buckets.
fn fetch_google(client: &Client, now_ms: i64) -> Result<Vec<QuotaReading>> {
    let Some(path) = google_oauth_path() else {
        return Ok(Vec::new());
    };
    let Some(content) = read_optional_file(&path)? else {
        return Ok(Vec::new());
    };
    let creds: GoogleOAuthFile = serde_json::from_str(&content)?;
    if creds.expiry_date.is_some_and(|exp| exp <= now_ms) {
        return Err("Google OAuth token is expired".into());
    }
    let Some(token) = creds.access_token.filter(|value| !value.is_empty()) else {
        return Ok(Vec::new());
    };

    let project = resolve_google_project(client, &token);
    let body = match project {
        Some(project) => serde_json::json!({ "project": project }),
        None => serde_json::json!({}),
    };

    let response: GoogleQuotaResponse = client
        .post(GOOGLE_QUOTA_URL)
        .bearer_auth(&token)
        .json(&body)
        .send()?
        .error_for_status()?
        .json()?;

    Ok(parse_google_quota(response, now_ms))
}

/// Resolves the Google Code Assist project ID from `GOOGLE_CLOUD_PROJECT` or `loadCodeAssist`.
fn resolve_google_project(client: &Client, token: &str) -> Option<String> {
    if let Ok(project) = env::var("GOOGLE_CLOUD_PROJECT")
        && !project.trim().is_empty()
    {
        return Some(project);
    }
    let body = serde_json::json!({
        "metadata": {
            "ideType": "IDE_UNSPECIFIED",
            "platform": "PLATFORM_UNSPECIFIED",
            "pluginType": "GEMINI"
        }
    });
    client
        .post(GOOGLE_LOAD_ASSIST_URL)
        .bearer_auth(token)
        .json(&body)
        .send()
        .ok()?
        .error_for_status()
        .ok()?
        .json::<GoogleLoadAssistResponse>()
        .ok()?
        .project
        .filter(|value| !value.is_empty())
}

/// Converts Google Code Assist quota buckets into per-model `QuotaReading`s.
fn parse_google_quota(response: GoogleQuotaResponse, now_ms: i64) -> Vec<QuotaReading> {
    let mut by_model: BTreeMap<Option<String>, Window> = BTreeMap::new();
    for bucket in response.buckets {
        let Some(remaining) = bucket.remaining_fraction else {
            continue;
        };
        if !remaining.is_finite() || !(0.0..=1.0).contains(&remaining) {
            continue;
        }
        let used_percent = ((1.0 - remaining) * 100.0).clamp(0.0, 100.0);
        let resets_at_ms = bucket.reset_time.as_deref().and_then(parse_rfc3339_ms);
        let limit_id = bucket.model_id.filter(|value| !value.is_empty());

        by_model.entry(limit_id).or_insert(Window {
            name: "quota".into(),
            minutes: None,
            resets_at_ms,
            used_percent,
        });
    }

    by_model
        .into_iter()
        .map(|(limit_id, window)| QuotaReading {
            observed_at_ms: now_ms,
            source_at_ms: now_ms,
            provider: "google".into(),
            provider_account_id: None,
            client: Some("gemini-cli".into()),
            session_id: None,
            limit_id,
            windows: vec![window],
        })
        .collect()
}

/// Parses an RFC3339 timestamp string into Unix milliseconds.
fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|time| time.timestamp_millis())
}

/// Reads a local credential file, returning `None` when the file does not exist.
fn read_optional_file(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("cannot read {}: {err}", path.display()).into()),
    }
}

/// Locates Codex CLI's `auth.json` under `CODEX_HOME` or `~/.codex`.
fn codex_auth_path() -> Option<PathBuf> {
    if let Ok(dir) = env::var("CODEX_HOME")
        && !dir.trim().is_empty()
    {
        return Some(PathBuf::from(dir).join("auth.json"));
    }
    dirs::home_dir().map(|home| home.join(".codex").join("auth.json"))
}

/// Locates Claude Code's `.credentials.json` under `CLAUDE_CONFIG_DIR` or `~/.claude`.
fn claude_credentials_path() -> Option<PathBuf> {
    if let Ok(dir) = env::var("CLAUDE_CONFIG_DIR")
        && !dir.trim().is_empty()
    {
        return Some(PathBuf::from(dir).join(".credentials.json"));
    }
    dirs::home_dir().map(|home| home.join(".claude").join(".credentials.json"))
}

/// Locates Gemini CLI's `oauth_creds.json` under `GEMINI_CLI_HOME` or `~/.gemini`.
fn google_oauth_path() -> Option<PathBuf> {
    if let Ok(dir) = env::var("GEMINI_CLI_HOME")
        && !dir.trim().is_empty()
    {
        return Some(PathBuf::from(dir).join("oauth_creds.json"));
    }
    dirs::home_dir().map(|home| home.join(".gemini").join("oauth_creds.json"))
}

#[cfg(test)]
mod tests {
    use super::{
        ClaudeUsageResponse, CodexUsageResponse, GoogleQuotaResponse, parse_claude_usage,
        parse_codex_usage, parse_google_quota,
    };
    use serde_json::json;

    /// Verifies Codex primary (5h) and secondary (weekly) rolling window decoding.
    #[test]
    fn parses_codex_usage_windows() {
        let raw = json!({
            "rate_limit": {
                "primary_window": {
                    "used_percent": 18.5,
                    "limit_window_seconds": 18000,
                    "reset_at": 1700000000
                },
                "secondary_window": {
                    "used_percent": 6.0,
                    "limit_window_seconds": 604800,
                    "reset_at": 1700500000
                }
            }
        });
        let parsed: CodexUsageResponse = serde_json::from_value(raw).unwrap();
        let reading = parse_codex_usage(parsed, Some("acct-123".into()), 1_700_000_000_000)
            .expect("codex reading");

        assert_eq!(reading.provider, "codex");
        assert_eq!(reading.provider_account_id.as_deref(), Some("acct-123"));
        assert_eq!(reading.windows.len(), 2);
        assert_eq!(reading.windows[0].name, "5h");
        assert_eq!(reading.windows[0].minutes, Some(300));
        assert_eq!(reading.windows[0].used_percent, 18.5);
        assert_eq!(reading.windows[0].resets_at_ms, Some(1_700_000_000_000));
        assert_eq!(reading.windows[1].name, "weekly");
        assert_eq!(reading.windows[1].minutes, Some(10_080));
        assert_eq!(reading.windows[1].used_percent, 6.0);
    }

    /// Verifies Claude Code overall and per-model weekly utilization decoding.
    #[test]
    fn parses_claude_usage_windows() {
        let raw = json!({
            "five_hour": {
                "utilization": 37.0,
                "resets_at": "2026-03-10T05:00:00Z"
            },
            "seven_day": {
                "utilization": 26.0,
                "resets_at": "2026-03-15T15:00:00Z"
            },
            "seven_day_opus": null,
            "seven_day_sonnet": {
                "utilization": 4.0,
                "resets_at": "2026-03-15T15:00:00Z"
            }
        });
        let parsed: ClaudeUsageResponse = serde_json::from_value(raw).unwrap();
        let readings = parse_claude_usage(parsed, 1_700_000_000_000);

        assert_eq!(readings.len(), 2);
        assert_eq!(readings[0].provider, "anthropic");
        assert!(readings[0].limit_id.is_none());
        assert_eq!(readings[0].windows.len(), 2);
        assert_eq!(readings[0].windows[0].name, "5h");
        assert_eq!(readings[0].windows[0].used_percent, 37.0);
        assert_eq!(readings[0].windows[1].name, "weekly");
        assert_eq!(readings[0].windows[1].used_percent, 26.0);

        assert_eq!(readings[1].limit_id.as_deref(), Some("sonnet"));
        assert_eq!(readings[1].windows[0].name, "weekly");
        assert_eq!(readings[1].windows[0].used_percent, 4.0);
    }

    /// Verifies Google Code Assist remaining-fraction conversion into used percentages.
    #[test]
    fn parses_google_quota_buckets() {
        let raw = json!({
            "buckets": [
                {
                    "modelId": "gemini-2.5-pro",
                    "remainingFraction": 0.75,
                    "resetTime": "2026-03-10T05:00:00Z"
                },
                {
                    "modelId": "gemini-2.5-flash",
                    "remainingFraction": 1.0,
                    "resetTime": "2026-03-10T05:00:00Z"
                }
            ]
        });
        let parsed: GoogleQuotaResponse = serde_json::from_value(raw).unwrap();
        let readings = parse_google_quota(parsed, 1_700_000_000_000);

        assert_eq!(readings.len(), 2);
        assert_eq!(readings[0].provider, "google");
        assert_eq!(readings[0].limit_id.as_deref(), Some("gemini-2.5-flash"));
        assert!((readings[0].windows[0].used_percent - 0.0).abs() < 1e-9);
        assert_eq!(readings[1].limit_id.as_deref(), Some("gemini-2.5-pro"));
        assert!((readings[1].windows[0].used_percent - 25.0).abs() < 1e-9);
    }
}
