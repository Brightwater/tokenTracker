use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub mod dashboard;

pub const MAX_BATCH: usize = 64;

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
