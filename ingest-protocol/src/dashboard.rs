use crate::Tokens;
use serde::{Deserialize, Serialize};

#[derive(Default, Deserialize, Serialize)]
pub struct Dashboard {
    pub chats: Vec<ChatModel>,
    pub days: Vec<DailyModel>,
    pub activity: Vec<ChatActivity>,
    pub quota: Vec<QuotaPoint>,
    #[serde(default)]
    pub estimates: Vec<QuotaEstimate>,
    #[serde(default)]
    pub subscription_values: Vec<SubscriptionValue>,
    pub collectors: i64,
    #[serde(default)]
    pub collector_statuses: Vec<CollectorStatus>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CollectorStatus {
    pub collector_id: String,
    pub last_seen_at_ms: i64,
    pub online: bool,
    pub chats: i64,
}

#[derive(Clone, Eq, Hash, PartialEq, Ord, PartialOrd, Deserialize, Serialize)]
pub struct ChatId {
    pub collector: String,
    pub client: String,
    pub session: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct ChatModel {
    pub chat: ChatId,
    pub model: String,
    pub provider: Option<String>,
    pub tokens: Tokens,
    pub messages: i64,
    pub usd: Option<f64>,
    #[serde(default)]
    pub last_active_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct DailyModel {
    pub date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub tokens: Tokens,
    #[serde(default)]
    pub usd: Option<f64>,
}

#[derive(Deserialize, Serialize)]
pub struct ChatActivity {
    pub chat: ChatId,
    pub model: String,
    pub hour_ms: i64,
    pub tokens: Tokens,
    #[serde(default)]
    pub usd: Option<f64>,
}

#[derive(Deserialize, Serialize)]
pub struct QuotaPoint {
    pub provider: String,
    pub account: String,
    pub window: String,
    pub limit: String,
    pub time_ms: i64,
    pub reset_ms: Option<i64>,
    pub used: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burn: Option<f64>,
}

#[derive(Deserialize, Serialize)]
pub struct QuotaEstimate {
    pub provider: String,
    pub account: String,
    pub limit: String,
    pub window: String,
    pub hour_ms: i64,
    pub chat: Option<ChatId>,
    pub points: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SubscriptionValue {
    pub provider: String,
    pub account: String,
    pub limit: String,
    pub window: String,
    pub observed_points: f64,
    pub observed_usd: f64,
    pub sample_count: i64,
    pub full_window_usd: f64,
    pub monthly_usd: Option<f64>,
    pub correlation: Option<f64>,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModelPrice {
    pub model: String,
    pub provider: Option<String>,
    pub input_per_million: f64,
    pub output_per_million: f64,
    pub cache_read_per_million: Option<f64>,
    pub cache_write_per_million: Option<f64>,
    pub updated_at_ms: i64,
}
