use crate::{Result, fs_util};
use chrono::{DateTime, Utc};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, ErrorKind, Read},
    path::{Path, PathBuf},
    time::Duration,
};
use token_tracker_protocol::{
    ANTIGRAVITY_CLAUDE_GPT_GROUP, ANTIGRAVITY_GEMINI_GROUP, DAY_MS, QuotaReading, Window,
};
use tracing::debug;

const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";

const FIVE_HOUR_MINUTES: i64 = 5 * 60;
const WEEK_MINUTES: i64 = 7 * 24 * 60;
const AGY_CACHE_MAX_AGE_MS: i64 = DAY_MS;

/// Fetches live quota readings from all locally authenticated providers, returning any new Antigravity cache timestamp.
pub fn fetch_all(
    client: &Client,
    last_agy_recorded_at_ms: Option<i64>,
    enforce_agy_staleness: bool,
) -> (Vec<QuotaReading>, Option<i64>) {
    let now_ms = Utc::now().timestamp_millis();
    let mut readings = Vec::new();
    let mut new_agy_recorded_at_ms = None;

    match fetch_codex(client, now_ms) {
        Ok(Some(reading)) => readings.push(reading),
        Ok(None) => {}
        Err(err) => debug!(provider = "codex", error = %err, "skipping quota sample"),
    }

    match fetch_claude(client, now_ms) {
        Ok(mut batch) => readings.append(&mut batch),
        Err(err) => debug!(provider = "anthropic", error = %err, "skipping quota sample"),
    }

    match fetch_antigravity(now_ms, last_agy_recorded_at_ms, enforce_agy_staleness) {
        Ok((mut batch, recorded_at)) => {
            readings.append(&mut batch);
            new_agy_recorded_at_ms = recorded_at;
        }
        Err(err) => debug!(provider = "antigravity", error = %err, "skipping quota sample"),
    }

    (readings, new_agy_recorded_at_ms)
}

/// Builds a standalone HTTP client and returns all native quota readings for the `quota` subcommand.
pub fn fetch_all_standalone() -> Result<Vec<QuotaReading>> {
    let client = Client::builder().timeout(Duration::from_secs(15)).build()?;
    Ok(fetch_all(&client, None, false).0)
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
struct AgyStatuslinePayload {
    email: Option<String>,
    session_id: Option<String>,
    model: Option<AgyStatuslineModel>,
    #[serde(default)]
    quota: BTreeMap<String, AgyQuotaBucket>,
}

#[derive(Deserialize)]
struct AgyStatuslineModel {
    display_name: Option<String>,
    id: Option<String>,
}

#[derive(Deserialize)]
struct AgyQuotaBucket {
    remaining_fraction: Option<f64>,
    reset_time: Option<String>,
    reset_in_seconds: Option<i64>,
}

#[derive(Deserialize, Serialize)]
struct CachedAgyQuota {
    recorded_at_ms: i64,
    readings: Vec<QuotaReading>,
}

/// Handles `tokenTracker-collector agy-statusline` by caching Antigravity quota JSON from stdin and printing a short statusline.
pub fn run_agy_statusline() -> Result<()> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(());
    }

    let payload: AgyStatuslinePayload = serde_json::from_str(trimmed)?;
    let now_ms = Utc::now().timestamp_millis();
    let readings = parse_agy_statusline(&payload, now_ms);
    let line = format_agy_statusline(&payload, &readings);

    if !readings.is_empty()
        && let Some(path) = agy_quota_cache_path()
    {
        write_agy_cache(
            &path,
            &CachedAgyQuota {
                recorded_at_ms: now_ms,
                readings,
            },
        )?;
    }

    println!("{line}");
    Ok(())
}

/// Reads the latest Antigravity quota snapshot cached by `agy-statusline`, skipping stale or already-uploaded snapshots.
fn fetch_antigravity(
    now_ms: i64,
    last_recorded_at_ms: Option<i64>,
    enforce_staleness: bool,
) -> Result<(Vec<QuotaReading>, Option<i64>)> {
    let Some(path) = agy_quota_cache_path() else {
        return Ok((Vec::new(), None));
    };
    fetch_antigravity_from_path(&path, now_ms, last_recorded_at_ms, enforce_staleness)
}

/// Reads and validates one cached Antigravity quota file, returning readings and its `recorded_at_ms` when accepted.
fn fetch_antigravity_from_path(
    path: &Path,
    now_ms: i64,
    last_recorded_at_ms: Option<i64>,
    enforce_staleness: bool,
) -> Result<(Vec<QuotaReading>, Option<i64>)> {
    let Some(content) = read_optional_file(path)? else {
        return Ok((Vec::new(), None));
    };
    let mut cached: CachedAgyQuota = serde_json::from_str(&content)?;
    if enforce_staleness
        && (cached.recorded_at_ms <= 0
            || now_ms.saturating_sub(cached.recorded_at_ms) > AGY_CACHE_MAX_AGE_MS
            || last_recorded_at_ms == Some(cached.recorded_at_ms))
    {
        return Ok((Vec::new(), None));
    }
    for reading in &mut cached.readings {
        reading.observed_at_ms = now_ms;
    }
    Ok((cached.readings, Some(cached.recorded_at_ms)))
}

/// Converts an Antigravity CLI `/statusline` JSON payload into normalized `QuotaReading`s.
fn parse_agy_statusline(payload: &AgyStatuslinePayload, now_ms: i64) -> Vec<QuotaReading> {
    let mut by_pool: BTreeMap<Option<String>, Vec<Window>> = BTreeMap::new();

    for (key, bucket) in &payload.quota {
        let Some(remaining) = bucket.remaining_fraction else {
            continue;
        };
        if !remaining.is_finite() || !(0.0..=1.0).contains(&remaining) {
            continue;
        }

        let used_percent = ((1.0 - remaining) * 100.0).clamp(0.0, 100.0);
        let resets_at_ms = bucket
            .reset_time
            .as_deref()
            .and_then(parse_rfc3339_ms)
            .filter(|ms| *ms > 0)
            .or_else(|| {
                bucket
                    .reset_in_seconds
                    .filter(|secs| *secs > 0)
                    .and_then(|secs| secs.checked_mul(1000))
                    .and_then(|ms| now_ms.checked_add(ms))
            });

        let (pool_id, window_name, minutes) = classify_agy_bucket(key, payload.email.as_deref());
        let entry = by_pool.entry(pool_id).or_default();
        if !entry.iter().any(|existing| existing.name == window_name) {
            entry.push(Window {
                name: window_name,
                minutes,
                resets_at_ms,
                used_percent,
            });
        }
    }

    by_pool
        .into_iter()
        .filter(|(_, windows)| !windows.is_empty())
        .map(|(provider_account_id, windows)| QuotaReading {
            observed_at_ms: now_ms,
            source_at_ms: now_ms,
            provider: "Antigravity".into(),
            provider_account_id,
            client: Some("antigravity-cli".into()),
            session_id: payload.session_id.clone(),
            limit_id: None,
            windows,
        })
        .collect()
}

/// Maps an Antigravity statusline bucket key (e.g. `gemini-weekly`, `claude-5h`) to its pool and window metadata.
fn classify_agy_bucket(key: &str, email: Option<&str>) -> (Option<String>, String, Option<i64>) {
    let lower = key.to_ascii_lowercase();
    let pool = if lower.contains("gemini") {
        Some(ANTIGRAVITY_GEMINI_GROUP.to_owned())
    } else if lower.contains("claude")
        || lower.contains("gpt")
        || lower.contains("3p")
        || lower.contains("third")
        || lower.contains("partner")
        || lower.contains("other")
    {
        Some(ANTIGRAVITY_CLAUDE_GPT_GROUP.to_owned())
    } else {
        email
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned)
    };

    let (window_name, minutes) = if lower.contains("weekly") || lower.contains("7d") {
        ("weekly".to_owned(), Some(WEEK_MINUTES))
    } else if lower.contains("5h") {
        ("5h".to_owned(), Some(FIVE_HOUR_MINUTES))
    } else {
        (key.to_owned(), None)
    };

    (pool, window_name, minutes)
}

/// Formats a compact one-line status bar string for Antigravity CLI's TUI.
fn format_agy_statusline(payload: &AgyStatuslinePayload, readings: &[QuotaReading]) -> String {
    let mut parts = Vec::new();
    if let Some(model) = payload.model.as_ref().and_then(|m| {
        m.display_name
            .as_deref()
            .or(m.id.as_deref())
            .filter(|value| !value.is_empty())
    }) {
        parts.push(model.to_owned());
    }
    for reading in readings {
        for window in &reading.windows {
            let remaining = (100.0 - window.used_percent).clamp(0.0, 100.0);
            parts.push(format!("{}: {:.0}% left", window.name, remaining));
        }
    }
    parts.join(" | ")
}

/// Atomically writes the cached Antigravity quota snapshot to disk.
fn write_agy_cache(path: &Path, cached: &CachedAgyQuota) -> Result<()> {
    let mut bytes = serde_json::to_vec(cached)?;
    bytes.push(b'\n');
    fs_util::write_atomic_bytes(path, &bytes)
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
    fs_util::codex_home_dir().map(|dir| dir.join("auth.json"))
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

/// Locates the cached Antigravity statusline quota file in the user's platform config directory.
fn agy_quota_cache_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("token-tracker").join("agy-quota.json"))
}

#[cfg(test)]
mod tests {
    use super::{
        AgyStatuslinePayload, CachedAgyQuota, ClaudeUsageResponse, CodexUsageResponse,
        parse_agy_statusline, parse_claude_usage, parse_codex_usage, write_agy_cache,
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

    /// Verifies Antigravity statusline JSON parsing, pool grouping, and cache file round-trip.
    #[test]
    fn parses_and_caches_agy_statusline_quota() {
        let now_ms = 1_700_000_000_000_i64;
        let raw = json!({
            "email": "dev@example.com",
            "session_id": "sess-123",
            "model": { "display_name": "Gemini 4 Neon" },
            "quota": {
                "gemini-5h": {
                    "remaining_fraction": 0.90,
                    "reset_in_seconds": 17000
                },
                "gemini-weekly": {
                    "remaining_fraction": 0.75,
                    "reset_time": "2026-07-06T07:50:32Z",
                    "reset_in_seconds": 560580
                },
                "3p-5h": {
                    "remaining_fraction": 1.0,
                    "reset_time": "1970-01-01T00:00:00Z"
                },
                "claude-weekly": {
                    "remaining_fraction": 0.60,
                    "reset_in_seconds": 500000
                }
            }
        });
        let payload: AgyStatuslinePayload = serde_json::from_value(raw).unwrap();
        let readings = parse_agy_statusline(&payload, now_ms);

        assert_eq!(readings.len(), 2);

        let claude_pool = readings
            .iter()
            .find(|r| r.provider_account_id.as_deref() == Some("claude-and-gpt-models"))
            .unwrap();
        assert_eq!(claude_pool.provider, "Antigravity");
        assert_eq!(claude_pool.windows.len(), 2);
        let claude_5h = claude_pool.windows.iter().find(|w| w.name == "5h").unwrap();
        assert!((claude_5h.used_percent - 0.0).abs() < 1e-9);
        assert!(claude_5h.resets_at_ms.is_none());
        let claude_weekly = claude_pool
            .windows
            .iter()
            .find(|w| w.name == "weekly")
            .unwrap();
        assert!((claude_weekly.used_percent - 40.0).abs() < 1e-9);

        let gemini_pool = readings
            .iter()
            .find(|r| r.provider_account_id.as_deref() == Some("gemini-models"))
            .unwrap();
        assert_eq!(gemini_pool.windows.len(), 2);
        let five_h = gemini_pool.windows.iter().find(|w| w.name == "5h").unwrap();
        assert!((five_h.used_percent - 10.0).abs() < 1e-9);
        assert_eq!(five_h.resets_at_ms, Some(now_ms + 17_000_000));
        let weekly = gemini_pool
            .windows
            .iter()
            .find(|w| w.name == "weekly")
            .unwrap();
        assert!((weekly.used_percent - 25.0).abs() < 1e-9);
        assert!(weekly.resets_at_ms.is_some());

        let dir = tempfile::tempdir().unwrap();
        let cache_path = dir.path().join("agy-quota.json");
        write_agy_cache(
            &cache_path,
            &CachedAgyQuota {
                recorded_at_ms: now_ms,
                readings,
            },
        )
        .unwrap();
        let loaded: CachedAgyQuota =
            serde_json::from_str(&std::fs::read_to_string(&cache_path).unwrap()).unwrap();
        assert_eq!(loaded.readings.len(), 2);
    }

    /// Verifies that `fetch_antigravity_from_path` skips unchanged and >24h stale caches when enforced.
    #[test]
    fn skips_unchanged_and_stale_agy_quota_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cache_path = dir.path().join("agy-quota.json");
        let recorded_at_ms = 1_750_000_000_000_i64;
        let payload: AgyStatuslinePayload = serde_json::from_str(
            r#"{"quota":{"gemini-5h":{"remaining_fraction":0.75,"reset_in_seconds":3600}}}"#,
        )
        .unwrap();
        let readings = parse_agy_statusline(&payload, recorded_at_ms);
        write_agy_cache(
            &cache_path,
            &CachedAgyQuota {
                recorded_at_ms,
                readings,
            },
        )
        .unwrap();

        // Fresh snapshot is accepted on first upload.
        let (first, ts) =
            super::fetch_antigravity_from_path(&cache_path, recorded_at_ms + 60_000, None, true)
                .unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(ts, Some(recorded_at_ms));

        // Same recorded_at_ms is skipped on subsequent polls.
        let (dup, dup_ts) = super::fetch_antigravity_from_path(
            &cache_path,
            recorded_at_ms + 120_000,
            Some(recorded_at_ms),
            true,
        )
        .unwrap();
        assert!(dup.is_empty());
        assert_eq!(dup_ts, None);

        // Snapshot older than 24h is skipped even when never uploaded before.
        let (stale, stale_ts) = super::fetch_antigravity_from_path(
            &cache_path,
            recorded_at_ms + super::AGY_CACHE_MAX_AGE_MS + 1,
            None,
            true,
        )
        .unwrap();
        assert!(stale.is_empty());
        assert_eq!(stale_ts, None);

        // Standalone CLI (`enforce_staleness = false`) still reads the cached snapshot.
        let (standalone, _) = super::fetch_antigravity_from_path(
            &cache_path,
            recorded_at_ms + super::AGY_CACHE_MAX_AGE_MS + 1,
            None,
            false,
        )
        .unwrap();
        assert_eq!(standalone.len(), 1);
    }
}
