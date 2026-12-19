use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub mod dashboard;

pub const MAX_BATCH: usize = 64;
/// Milliseconds in one hour.
pub const HOUR_MS: i64 = 3_600_000;
/// Milliseconds in one 24-hour day.
pub const DAY_MS: i64 = 24 * HOUR_MS;
/// Shared recency window (5 minutes) for live chat activity across collector, aggregator, and UI.
pub const ACTIVE_CHAT_WINDOW_MS: i64 = 5 * 60 * 1000;
/// Tolerance for minor provider clock jitter in quota window reset timestamps.
pub const RESET_JITTER_MS: i64 = 60_000;

/// Canonical lowercase provider name for Antigravity quota pools.
pub const ANTIGRAVITY_PROVIDER: &str = "antigravity";
/// Canonical Antigravity sub-pool slug for Gemini models.
pub const ANTIGRAVITY_GEMINI_GROUP: &str = "gemini-models";
/// Canonical Antigravity sub-pool slug for Claude and GPT models.
pub const ANTIGRAVITY_CLAUDE_GPT_GROUP: &str = "claude-and-gpt-models";

/// Returns true when the chat client harness belongs to Antigravity rather than a standalone CLI.
pub fn is_antigravity_client(client: &str) -> bool {
    matches!(
        client.to_ascii_lowercase().as_str(),
        "antigravity" | "antigravity-cli" | "antigravity-extension"
    )
}

/// Maps an Antigravity chat model to its quota pool slug, or `None` when the model family is unknown.
pub fn antigravity_model_group(model: &str, model_provider: Option<&str>) -> Option<&'static str> {
    let model_lower = model.to_ascii_lowercase();
    let provider_lower = model_provider.unwrap_or_default().to_ascii_lowercase();

    if model_lower.starts_with("gemini") || provider_lower == "google" {
        Some(ANTIGRAVITY_GEMINI_GROUP)
    } else if model_lower.starts_with("claude")
        || model_lower.starts_with("gpt")
        || matches!(provider_lower.as_str(), "anthropic" | "openai")
    {
        Some(ANTIGRAVITY_CLAUDE_GPT_GROUP)
    } else {
        None
    }
}

/// Matches a standalone chat client harness to a lowercase subscription quota provider name.
pub fn client_matches_provider(client: &str, provider_lower: &str) -> bool {
    let client_lower = client.to_ascii_lowercase();
    if client_lower == provider_lower {
        return true;
    }
    matches!(
        (provider_lower, client_lower.as_str()),
        ("anthropic", "claude" | "claude-code")
            | ("claude", "claude-code")
            | ("openai", "codex")
            | ("google", "gemini" | "gemini-cli")
            | ("gemini", "gemini-cli")
    )
}

#[derive(Deserialize, Serialize)]
pub struct Batch {
    pub first_sequence: i64,
    pub events: Vec<Event>,
}

#[derive(Deserialize, Serialize)]
pub struct Checkpoint {
    pub last_committed_sequence: i64,
}

#[derive(Default, Deserialize, Serialize)]
pub struct Resume {
    pub last_committed_sequence: i64,
    pub chats: HashSet<ChatTotal>,
    pub completed_days: HashSet<String>,
}

#[derive(PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct ChatTotal {
    pub client: String,
    pub session_id: Option<String>,
    pub model: String,
    pub provider: Option<String>,
    pub tokens: Tokens,
    pub message_count: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Ephemeral live status reported by a collector for one actively changing chat session.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct LiveActivity {
    pub client: String,
    pub session_id: String,
    pub status: String,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct AccountRef {
    pub provider: String,
    pub provider_account_id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Chat {
        observed_at_ms: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_at_ms: Option<i64>,
        session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<AccountRef>,
        usage: ModelUsage,
    },
    Day {
        observed_at_ms: i64,
        date: String,
        cost_is_complete: Option<bool>,
        rows: Vec<ModelUsage>,
    },
    Quota(QuotaReading),
}

#[derive(Deserialize, Serialize)]
pub struct QuotaReading {
    pub observed_at_ms: i64,
    pub source_at_ms: i64,
    pub provider: String,
    pub provider_account_id: Option<String>,
    pub client: Option<String>,
    pub session_id: Option<String>,
    pub limit_id: Option<String>,
    pub windows: Vec<Window>,
}

#[derive(Deserialize, Serialize)]
pub struct ModelUsage {
    pub client: String,
    pub model: String,
    pub provider: Option<String>,
    pub tokens: Tokens,
    pub message_count: i64,
    pub estimated_cost_usd: Option<f64>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub reasoning: i64,
}

impl Tokens {
    /// Returns the sum across all five additive token categories.
    pub fn total(self) -> i64 {
        self.input + self.output + self.cache_read + self.cache_write + self.reasoning
    }
}

#[derive(Deserialize, Serialize)]
pub struct Window {
    pub name: String,
    pub minutes: Option<i64>,
    pub resets_at_ms: Option<i64>,
    pub used_percent: f64,
}
