use std::{collections::HashMap, env, error::Error, time::Duration};

use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use sqlx::SqlitePool;
use token_tracker_protocol::{Tokens, dashboard::ModelPrice};
use tracing::{error, info, warn};

use crate::database::pricing as db_pricing;

const DEFAULT_PRICING_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
const PRICING_URL_ENV: &str = "TOKEN_TRACKER_PRICING_URL";
const TOKENS_PER_MILLION: f64 = 1_000_000.0;
const REFRESH_INTERVAL: Duration = Duration::from_secs(3600);

/// In-memory index over cached `model_prices` rows for fast per-request cost lookups.
pub struct PriceCatalog {
    by_lower: HashMap<String, ModelPrice>,
}

impl PriceCatalog {
    /// Builds a case-insensitive lookup index from database pricing rows.
    pub fn from_rows(rows: Vec<ModelPrice>) -> Self {
        let mut by_lower = HashMap::with_capacity(rows.len());
        for row in rows {
            by_lower.insert(row.model.to_ascii_lowercase(), row);
        }
        Self { by_lower }
    }

    /// Looks up a model's API rates by exact name, provider prefix (including LiteLLM aliases), or bare name.
    pub fn lookup(&self, model: &str, provider: Option<&str>) -> Option<&ModelPrice> {
        let model_lower = model.to_ascii_lowercase();
        if let Some(price) = self.by_lower.get(&model_lower) {
            return Some(price);
        }
        if let Some(provider) = provider.filter(|value| !value.is_empty()) {
            let provider_lower = provider.to_ascii_lowercase();
            let qualified = format!("{provider_lower}/{model_lower}");
            if let Some(price) = self.by_lower.get(&qualified) {
                return Some(price);
            }
            for alias in litellm_provider_aliases(&provider_lower) {
                let aliased = format!("{alias}/{model_lower}");
                if let Some(price) = self.by_lower.get(&aliased) {
                    return Some(price);
                }
            }
        }
        if let Some((_, bare)) = model_lower.split_once('/')
            && let Some(price) = self.by_lower.get(bare)
        {
            return Some(price);
        }
        None
    }

    /// Calculates API-equivalent USD cost for `tokens` using cached per-1M rates.
    pub fn calculate_cost(
        &self,
        model: &str,
        provider: Option<&str>,
        tokens: Tokens,
    ) -> Option<f64> {
        let price = self.lookup(model, provider)?;
        let input = (tokens.input.max(0) as f64) * price.input_per_million / TOKENS_PER_MILLION;
        let output = ((tokens.output.max(0) + tokens.reasoning.max(0)) as f64)
            * price.output_per_million
            / TOKENS_PER_MILLION;
        let cache_read = (tokens.cache_read.max(0) as f64)
            * price.cache_read_per_million.unwrap_or(0.0)
            / TOKENS_PER_MILLION;
        let cache_write = (tokens.cache_write.max(0) as f64)
            * price.cache_write_per_million.unwrap_or(0.0)
            / TOKENS_PER_MILLION;

        let total = input + output + cache_read + cache_write;
        total.is_finite().then_some(total)
    }
}

#[derive(Deserialize)]
struct LiteLlmEntry {
    alias_of: Option<String>,
    litellm_provider: Option<String>,
    input_cost_per_token: Option<f64>,
    output_cost_per_token: Option<f64>,
    cache_read_input_token_cost: Option<f64>,
    cache_creation_input_token_cost: Option<f64>,
}

/// Returns all cached model API pricing rates for the dashboard.
pub async fn get(State(pool): State<SqlitePool>) -> Result<Json<Vec<ModelPrice>>, StatusCode> {
    let prices = db_pricing::list_prices(&pool).await.map_err(|err| {
        error!(error = %err, "model price query failed");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    Ok(Json(prices))
}

/// Fetches the latest model pricing catalog and persists valid per-1M rates into SQLite.
pub async fn refresh_once(pool: &SqlitePool) -> Result<usize, Box<dyn Error + Send + Sync>> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?;
    refresh_once_with_client(&client, pool).await
}

/// Fetches the latest model pricing catalog using a shared HTTP client and upserts rates into SQLite.
async fn refresh_once_with_client(
    client: &reqwest::Client,
    pool: &SqlitePool,
) -> Result<usize, Box<dyn Error + Send + Sync>> {
    let url = env::var(PRICING_URL_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_PRICING_URL.to_owned());

    let body = client
        .get(&url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let prices = parse_litellm_catalog(&body, crate::current_time_ms())?;
    let count = prices.len();
    db_pricing::upsert_prices(pool, &prices).await?;
    Ok(count)
}

/// Spawns a non-blocking background task that refreshes model prices immediately and hourly thereafter.
pub fn start_background_refresh(pool: SqlitePool) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let client = match reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
        {
            Ok(client) => client,
            Err(err) => {
                warn!(error = %err, "cannot initialize pricing HTTP client; using cached rates");
                return;
            }
        };

        let mut ticker = tokio::time::interval(REFRESH_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            match refresh_once_with_client(&client, &pool).await {
                Ok(count) => info!(models = count, "refreshed API model prices"),
                Err(err) => warn!(error = %err, "model price refresh failed; using cached rates"),
            }
        }
    })
}

/// Maximum alias hops to follow when resolving LiteLLM `alias_of` entries.
const MAX_ALIAS_DEPTH: usize = 8;

/// Parses LiteLLM's `model_prices_and_context_window.json` into USD-per-1M-token rows,
/// expanding `alias_of` entries to inherit their target model's rates.
fn parse_litellm_catalog(
    raw_json: &str,
    updated_at_ms: i64,
) -> Result<Vec<ModelPrice>, serde_json::Error> {
    let entries: HashMap<String, serde_json::Value> = serde_json::from_str(raw_json)?;
    let mut by_model: HashMap<String, ModelPrice> = HashMap::new();
    let mut aliases: HashMap<String, String> = HashMap::new();

    for (model, value) in entries {
        if model == "sample_spec" || model.trim().is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_value::<LiteLlmEntry>(value) else {
            continue;
        };
        if let (Some(input_per_million), Some(output_per_million)) = (
            to_per_million(entry.input_cost_per_token),
            to_per_million(entry.output_cost_per_token),
        ) {
            by_model.insert(
                model.clone(),
                ModelPrice {
                    model,
                    provider: entry.litellm_provider.filter(|value| !value.is_empty()),
                    input_per_million,
                    output_per_million,
                    cache_read_per_million: to_per_million(entry.cache_read_input_token_cost),
                    cache_write_per_million: to_per_million(entry.cache_creation_input_token_cost),
                    updated_at_ms,
                },
            );
            continue;
        }
        if let Some(target) = entry.alias_of.filter(|value| !value.trim().is_empty()) {
            aliases.insert(model, target);
        }
    }

    let mut prices: Vec<ModelPrice> = by_model.values().cloned().collect();
    for (alias_model, initial_target) in &aliases {
        if let Some(target_price) = resolve_alias_target(initial_target, &by_model, &aliases) {
            let mut aliased = target_price.clone();
            aliased.model = alias_model.clone();
            prices.push(aliased);
        }
    }

    prices.sort_by(|a, b| a.model.cmp(&b.model));
    Ok(prices)
}

/// Follows LiteLLM `alias_of` links up to `MAX_ALIAS_DEPTH` hops to find a concrete `ModelPrice`.
fn resolve_alias_target<'a>(
    initial_target: &'a str,
    by_model: &'a HashMap<String, ModelPrice>,
    aliases: &'a HashMap<String, String>,
) -> Option<&'a ModelPrice> {
    let mut current = initial_target;
    for _ in 0..MAX_ALIAS_DEPTH {
        if let Some(price) = by_model.get(current) {
            return Some(price);
        }
        current = aliases.get(current)?.as_str();
    }
    None
}

/// Returns LiteLLM provider key prefixes corresponding to a chat's reported `model_provider`.
fn litellm_provider_aliases(provider_lower: &str) -> &'static [&'static str] {
    match provider_lower {
        "google" => &["gemini", "vertex_ai"],
        "openai" => &["openai"],
        "anthropic" => &["anthropic"],
        _ => &[],
    }
}

/// Converts a non-negative per-token USD rate into USD per 1M tokens.
fn to_per_million(rate: Option<f64>) -> Option<f64> {
    let value = rate?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    Some(value * TOKENS_PER_MILLION)
}

#[cfg(test)]
mod tests {
    use super::{PriceCatalog, parse_litellm_catalog};
    use token_tracker_protocol::Tokens;

    /// Verifies LiteLLM per-token parsing into per-1M rates and token cost calculation.
    #[test]
    fn parses_litellm_rates_and_calculates_cost() {
        let raw = r#"{
            "sample_spec": { "input_cost_per_token": 0.0 },
            "claude-sonnet-4": {
                "litellm_provider": "anthropic",
                "input_cost_per_token": 0.000003,
                "output_cost_per_token": 0.000015,
                "cache_read_input_token_cost": 0.0000003,
                "cache_creation_input_token_cost": 0.00000375
            },
            "openai/gpt-5": {
                "litellm_provider": "openai",
                "input_cost_per_token": 0.000002,
                "output_cost_per_token": 0.00001
            },
            "gemini/gemini-4-neon": {
                "litellm_provider": "gemini",
                "input_cost_per_token": 0.000001,
                "output_cost_per_token": 0.000004
            }
        }"#;

        let rows = parse_litellm_catalog(raw, 1_700_000_000_000).unwrap();
        assert_eq!(rows.len(), 3);

        let catalog = PriceCatalog::from_rows(rows);
        let cost = catalog
            .calculate_cost(
                "claude-sonnet-4",
                Some("anthropic"),
                Tokens {
                    input: 1_000_000,
                    output: 500_000,
                    cache_read: 1_000_000,
                    cache_write: 0,
                    reasoning: 500_000,
                },
            )
            .unwrap();
        // 1M input ($3) + (0.5M output + 0.5M reasoning) ($15) + 1M cache_read ($0.30) = $18.30
        assert!((cost - 18.30).abs() < 1e-9);

        // Provider-qualified lookup: bare "gpt-5" with provider "openai" matches "openai/gpt-5".
        let gpt_cost = catalog
            .calculate_cost(
                "gpt-5",
                Some("openai"),
                Tokens {
                    input: 500_000,
                    output: 100_000,
                    cache_read: 0,
                    cache_write: 0,
                    reasoning: 0,
                },
            )
            .unwrap();
        assert!((gpt_cost - 2.0).abs() < 1e-9);

        // LiteLLM alias lookup: "gemini-4-neon" with provider "google" matches "gemini/gemini-4-neon".
        let gemini_cost = catalog
            .calculate_cost(
                "gemini-4-neon",
                Some("google"),
                Tokens {
                    input: 1_000_000,
                    output: 250_000,
                    cache_read: 0,
                    cache_write: 0,
                    reasoning: 0,
                },
            )
            .unwrap();
        assert!((gemini_cost - 2.0).abs() < 1e-9);
    }

    /// Verifies LiteLLM `alias_of` entries inherit their target's rates and safely skip cycles or missing targets.
    #[test]
    fn resolves_litellm_aliases_including_gemini_helium() {
        let raw = r#"{
            "gemini/gemini-helium": {
                "litellm_provider": "gemini",
                "input_cost_per_token": 0.0000015,
                "output_cost_per_token": 0.0000075,
                "cache_read_input_token_cost": 0.000000075
            },
            "gemini/gemini-4-helium": {
                "alias_of": "gemini/gemini-helium"
            },
            "gemini/gemini-helium-chained": {
                "alias_of": "gemini/gemini-4-helium"
            },
            "broken/dangling": {
                "alias_of": "broken/nonexistent"
            },
            "broken/cycle-a": {
                "alias_of": "broken/cycle-b"
            },
            "broken/cycle-b": {
                "alias_of": "broken/cycle-a"
            }
        }"#;

        let rows = parse_litellm_catalog(raw, 1_700_000_000_000).unwrap();
        assert_eq!(rows.len(), 3);

        let catalog = PriceCatalog::from_rows(rows);
        let tokens = Tokens {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 1_000_000,
            cache_write: 0,
            reasoning: 0,
        };

        // 1M input ($1.50) + 1M output ($7.50) + 1M cache_read ($0.075) = $9.075
        let helium_cost = catalog
            .calculate_cost("gemini-4-helium", Some("google"), tokens)
            .unwrap();
        assert!((helium_cost - 9.075).abs() < 1e-9);

        let chained_cost = catalog
            .calculate_cost("gemini-helium-chained", Some("google"), tokens)
            .unwrap();
        assert!((chained_cost - 9.075).abs() < 1e-9);

        assert!(catalog.lookup("broken/dangling", None).is_none());
        assert!(catalog.lookup("broken/cycle-a", None).is_none());
    }
}
