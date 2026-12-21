mod buckets;
mod chats;
mod format;
mod overview;
mod settings;
mod subscriptions;
mod trend_chart;

use crate::AppWindow;
use chrono::Utc;
use format::{
    add_tokens, cache_rate_text, chat_name, compact, format_reset, format_usd, format_usd_exact,
    relative_time, token_split_text,
};
use slint::{ModelRc, VecModel};
use std::rc::Rc;
use token_tracker_protocol::{
    ACTIVE_CHAT_WINDOW_MS,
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
    ToggleChatChartMode(bool),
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
    pub chat_chart_show_usage: bool,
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
            chat_chart_show_usage: false,
            chat_chart_size: (820, 152),
            selected_chat: None,
            ordered_chats: Vec::new(),
            recent_chats: Vec::new(),
        }
    }

    /// Applies one UI action to the local selection state, returning `true` when a re-render is needed.
    pub fn apply(&mut self, action: Action, window: &AppWindow) -> bool {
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
                return update_chart_size(&mut self.chart_logical_size, w, h);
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
                return update_chart_size(&mut self.sub_quota_chart_size, w, h);
            }
            Action::ResizeSubTrendChart(w, h) => {
                return update_chart_size(&mut self.sub_trend_chart_size, w, h);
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
            Action::ToggleChatChartMode(show_usage) => {
                self.chat_chart_show_usage = show_usage;
                window.set_chat_chart_show_usage(show_usage);
            }
            Action::ResizeChatChart(w, h) => {
                return update_chart_size(&mut self.chat_chart_size, w, h);
            }
        }
        true
    }

    /// Recomputes sidebar badges and the currently visible page so hidden pages avoid rebuilding Slint models.
    pub fn render(&mut self, window: &AppWindow) {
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
    fn render_sidebar_summary(&self, window: &AppWindow) {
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

/// Updates a logical chart size if both dimensions are positive and changed.
fn update_chart_size(target: &mut (u32, u32), width: i32, height: i32) -> bool {
    if width <= 0 || height <= 0 {
        return false;
    }
    let next = (width as u32, height as u32);
    if *target == next {
        return false;
    }
    *target = next;
    true
}

/// Wraps a Rust vector into a Slint `ModelRc` for list bindings.
pub(super) fn list<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(items)))
}

#[cfg(test)]
mod tests {
    use super::update_chart_size;

    /// Verifies `update_chart_size` rejects non-positive and unchanged dimensions.
    #[test]
    fn update_chart_size_rejects_nonpositive_and_unchanged_dimensions() {
        let mut size = (560, 196);
        assert!(!update_chart_size(&mut size, 0, 196));
        assert!(!update_chart_size(&mut size, 560, -1));
        assert!(!update_chart_size(&mut size, 560, 196));
        assert!(update_chart_size(&mut size, 640, 200));
        assert_eq!(size, (640, 200));
    }
}
