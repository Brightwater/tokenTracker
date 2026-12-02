mod chats;
mod overview;
mod settings;
mod subscriptions;
mod trend_chart;

use crate::DemoWindow;
use chrono::{DateTime, Local, TimeZone, Utc};
use slint::{ModelRc, VecModel};
use std::rc::Rc;
use token_tracker_protocol::{
    Tokens,
    dashboard::{ChatId, Dashboard},
};

/// Active time window used for Overview totals, charts, and top-subscription ranking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeRange {
    Day,
    Week,
    Month,
    All,
}

impl TimeRange {
    /// Maps a Slint tab index to its time range, defaulting to 7D.
    pub fn from_index(index: i32) -> Self {
        match index {
            0 => Self::Day,
            2 => Self::Month,
            3 => Self::All,
            _ => Self::Week,
        }
    }

    /// Converts the time range back to its Slint tab index.
    pub fn to_index(self) -> i32 {
        match self {
            Self::Day => 0,
            Self::Week => 1,
            Self::Month => 2,
            Self::All => 3,
        }
    }

    /// Returns a concise uppercase label for KPI cards and subtitles.
    pub fn label(self) -> &'static str {
        match self {
            Self::Day => "24H",
            Self::Week => "7D",
            Self::Month => "30D",
            Self::All => "ALL TIME",
        }
    }
}

/// Sort order for the Chats master list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatSort {
    Recent,
    Tokens,
    Value,
}

impl ChatSort {
    /// Maps a Slint pill index to its chat sort order, defaulting to Most Recent.
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Tokens,
            2 => Self::Value,
            _ => Self::Recent,
        }
    }

    /// Converts the chat sort order back to its Slint pill index.
    pub fn to_index(self) -> i32 {
        match self {
            Self::Recent => 0,
            Self::Tokens => 1,
            Self::Value => 2,
        }
    }
}

/// User-initiated view state transitions handled on the UI thread.
pub enum Action {
    Page(i32),
    Range(TimeRange),
    ToggleChartMode(bool),
    ResizeChart(i32, i32),
    SelectSubscription(i32),
    SelectSubRange(TimeRange),
    ToggleSubChartMode(bool),
    ResizeSubQuotaChart(i32, i32),
    ResizeSubTrendChart(i32, i32),
    SelectChat(i32),
    OpenChatFromOverview(i32),
    SetChatSort(ChatSort),
    SelectChatRange(TimeRange),
    ResizeChatChart(i32, i32),
}

/// UI-thread state holding the latest dashboard snapshot and active selections.
pub struct State {
    pub data: Dashboard,
    pub range: TimeRange,
    pub chart_show_usd: bool,
    pub chart_logical_size: (u32, u32),
    pub selected_subscription: usize,
    pub sub_range: TimeRange,
    pub sub_chart_show_usd: bool,
    pub sub_quota_chart_size: (u32, u32),
    pub sub_trend_chart_size: (u32, u32),
    pub chat_sort: ChatSort,
    pub chat_range: TimeRange,
    pub chat_chart_size: (u32, u32),
    pub selected_chat: Option<ChatId>,
    pub ordered_chats: Vec<ChatId>,
    pub recent_chats: Vec<ChatId>,
}

impl State {
    /// Creates an empty initial state using the caller's saved default overview range.
    pub fn new(default_range: TimeRange) -> Self {
        Self {
            data: Dashboard::default(),
            range: default_range,
            chart_show_usd: false,
            chart_logical_size: (560, 196),
            selected_subscription: 0,
            sub_range: TimeRange::Week,
            sub_chart_show_usd: false,
            sub_quota_chart_size: (380, 184),
            sub_trend_chart_size: (560, 196),
            chat_sort: ChatSort::Recent,
            chat_range: TimeRange::Week,
            chat_chart_size: (820, 152),
            selected_chat: None,
            ordered_chats: Vec::new(),
            recent_chats: Vec::new(),
        }
    }

    /// Applies one UI action to the local selection state.
    pub fn apply(&mut self, action: Action, window: &DemoWindow) {
        match action {
            Action::Page(page) => {
                window.set_active_page(page);
            }
            Action::Range(range) => {
                self.range = range;
                window.set_time_range(range.to_index());
            }
            Action::ToggleChartMode(show_usd) => {
                self.chart_show_usd = show_usd;
                window.set_ov_chart_show_usd(show_usd);
            }
            Action::ResizeChart(w, h) => {
                if w > 0 && h > 0 {
                    self.chart_logical_size = (w as u32, h as u32);
                }
            }
            Action::SelectSubscription(index) => {
                if index >= 0 {
                    self.selected_subscription = index as usize;
                }
            }
            Action::SelectSubRange(range) => {
                self.sub_range = match range {
                    TimeRange::Day | TimeRange::Week | TimeRange::Month => range,
                    TimeRange::All => TimeRange::Month,
                };
                window.set_sub_range(self.sub_range.to_index());
            }
            Action::ToggleSubChartMode(show_usd) => {
                self.sub_chart_show_usd = show_usd;
                window.set_sub_chart_show_usd(show_usd);
            }
            Action::ResizeSubQuotaChart(w, h) => {
                if w > 0 && h > 0 {
                    self.sub_quota_chart_size = (w as u32, h as u32);
                }
            }
            Action::ResizeSubTrendChart(w, h) => {
                if w > 0 && h > 0 {
                    self.sub_trend_chart_size = (w as u32, h as u32);
                }
            }
            Action::SelectChat(index) => {
                if let Some(id) = usize::try_from(index)
                    .ok()
                    .and_then(|i| self.ordered_chats.get(i))
                {
                    self.selected_chat = Some(id.clone());
                }
            }
            Action::OpenChatFromOverview(index) => {
                if let Some(id) = usize::try_from(index)
                    .ok()
                    .and_then(|i| self.recent_chats.get(i))
                {
                    self.selected_chat = Some(id.clone());
                    window.set_active_page(2);
                }
            }
            Action::SetChatSort(sort) => {
                self.chat_sort = sort;
                window.set_chat_sort_mode(sort.to_index());
            }
            Action::SelectChatRange(range) => {
                self.chat_range = match range {
                    TimeRange::Day | TimeRange::Week | TimeRange::Month => range,
                    TimeRange::All => TimeRange::Month,
                };
                window.set_chat_chart_range(self.chat_range.to_index());
            }
            Action::ResizeChatChart(w, h) => {
                if w > 0 && h > 0 {
                    self.chat_chart_size = (w as u32, h as u32);
                }
            }
        }
    }

    /// Recomputes sidebar badges and the currently visible page so hidden pages avoid rebuilding Slint models.
    pub fn render(&mut self, window: &DemoWindow) {
        let now = Utc::now();
        window.set_time_range(self.range.to_index());
        window.set_chat_sort_mode(self.chat_sort.to_index());
        self.render_sidebar_summary(window);

        match window.get_active_page() {
            0 => self.render_overview(window, now),
            1 => self.render_subscriptions(window, now),
            2 => self.render_chats(window, now),
            _ => self.render_settings(window, now),
        }
    }

    /// Updates lightweight sidebar counts and collector online summary without rebuilding page lists.
    fn render_sidebar_summary(&self, window: &DemoWindow) {
        let mut subs: std::collections::BTreeSet<(&str, &str)> = std::collections::BTreeSet::new();
        for q in &self.data.quota {
            subs.insert((q.provider.as_str(), q.account.as_str()));
        }
        for v in &self.data.subscription_values {
            subs.insert((v.provider.as_str(), v.account.as_str()));
        }
        window.set_nav_sub_count(
            if subs.is_empty() {
                String::new()
            } else {
                subs.len().to_string()
            }
            .into(),
        );

        let mut chats: std::collections::HashSet<&ChatId> = std::collections::HashSet::new();
        for row in &self.data.chats {
            chats.insert(&row.chat);
        }
        window.set_nav_chat_count(
            if chats.is_empty() {
                String::new()
            } else {
                chats.len().to_string()
            }
            .into(),
        );

        let total = self.data.collector_statuses.len();
        let online_count = self
            .data
            .collector_statuses
            .iter()
            .filter(|c| c.online)
            .count();
        if total == 0 && self.data.collectors > 0 {
            window.set_collectors_summary(format!("{} tracked", self.data.collectors).into());
        } else {
            window.set_collectors_summary(format!("{online_count}/{total} online").into());
        }
    }
}

/// Wraps a Rust vector into a Slint `ModelRc` for list bindings.
pub(super) fn list<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(items)))
}

/// Formats token counts compactly (`1.4M`, `320k`, `840`).
pub(super) fn compact(value: i64) -> String {
    let abs = value.unsigned_abs() as f64;
    let sign = if value < 0 { "-" } else { "" };
    if abs >= 1_000_000_000.0 {
        format!("{sign}{:.2}B", abs / 1_000_000_000.0)
    } else if abs >= 1_000_000.0 {
        format!("{sign}{:.2}M", abs / 1_000_000.0)
    } else if abs >= 1_000.0 {
        format!("{sign}{:.1}k", abs / 1_000.0)
    } else {
        format!("{value}")
    }
}

/// Formats an optional USD value, showing an em-dash when unpriced.
pub(super) fn format_usd(value: Option<f64>) -> String {
    match value {
        Some(v) if v >= 100.0 => format!("${v:.0}"),
        Some(v) if v >= 1.0 => format!("${v:.2}"),
        Some(v) if v > 0.0 => format!("${v:.3}"),
        Some(_) => "$0.00".into(),
        None => "—".into(),
    }
}

/// Formats a non-optional USD value cleanly.
pub(super) fn format_usd_exact(v: f64) -> String {
    if v >= 100.0 {
        format!("${v:.0}")
    } else if v >= 1.0 {
        format!("${v:.2}")
    } else if v > 0.0 {
        format!("${v:.3}")
    } else {
        "$0.00".into()
    }
}

/// Formats a token bundle into `In / Out / Cached` summary text.
pub(super) fn token_split_text(tokens: Tokens) -> String {
    let cached = tokens.cache_read + tokens.cache_write;
    let output = tokens.output + tokens.reasoning;
    format!(
        "In {} · Out {} · Cached {}",
        compact(tokens.input),
        compact(output),
        compact(cached)
    )
}

/// Computes cache hit percentage (`cache_read / (input + cache_read)`) formatted for display.
pub(super) fn cache_rate_text(tokens: Tokens) -> String {
    let denom = tokens.input + tokens.cache_read;
    if denom <= 0 {
        return "—".into();
    }
    format!("{:.1}%", 100.0 * tokens.cache_read as f64 / denom as f64)
}

/// Adds two `Tokens` structs component-wise.
pub(super) fn add_tokens(a: Tokens, b: Tokens) -> Tokens {
    Tokens {
        input: a.input + b.input,
        output: a.output + b.output,
        cache_read: a.cache_read + b.cache_read,
        cache_write: a.cache_write + b.cache_write,
        reasoning: a.reasoning + b.reasoning,
    }
}

/// Formats a UTC millisecond timestamp as a short relative age (`Just now`, `4m ago`, `2d ago`).
pub(super) fn relative_time(timestamp_ms: i64, now: DateTime<Utc>) -> String {
    if timestamp_ms <= 0 {
        return String::new();
    }
    let delta_secs = (now.timestamp_millis() - timestamp_ms).max(0) / 1000;
    if delta_secs < 45 {
        "Just now".into()
    } else if delta_secs < 3_600 {
        format!("{}m ago", delta_secs / 60)
    } else if delta_secs < 86_400 {
        format!("{}h ago", delta_secs / 3_600)
    } else if delta_secs < 86_400 * 14 {
        format!("{}d ago", delta_secs / 86_400)
    } else {
        Utc.timestamp_millis_opt(timestamp_ms)
            .single()
            .map(|dt| dt.with_timezone(&Local).format("%b %d").to_string())
            .unwrap_or_else(|| "Unknown".into())
    }
}

/// Formats a quota window reset timestamp as a readable countdown (`Resets in 2d 14h`).
pub(super) fn format_reset(reset_ms: Option<i64>, now: DateTime<Utc>) -> String {
    let Some(reset_ms) = reset_ms else {
        return "Reset time unavailable".into();
    };
    if reset_ms <= 0 {
        return "Reset time unavailable".into();
    }
    let remaining_secs = (reset_ms - now.timestamp_millis()) / 1000;
    if remaining_secs <= 0 {
        return "Resetting soon".into();
    }
    let days = remaining_secs / 86_400;
    let hours = (remaining_secs % 86_400) / 3_600;
    let mins = (remaining_secs % 3_600) / 60;
    if days > 0 {
        format!("Resets in {days}d {hours}h")
    } else if hours > 0 {
        format!("Resets in {hours}h {mins}m")
    } else {
        format!("Resets in {mins}m")
    }
}

/// Labels a chat with its session identifier or a fallback when missing.
pub(super) fn chat_name(chat: &ChatId) -> &str {
    chat.session.as_deref().unwrap_or("Unidentified session")
}
