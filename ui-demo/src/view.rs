mod chats;
mod estimates;
mod quota;

use crate::DemoWindow;
use chrono::{Local, Utc};
use slint::{ModelRc, VecModel};
use token_tracker_protocol::{
    Tokens,
    dashboard::{ChatId, Dashboard},
};

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub enum Ranking {
    #[default]
    AllTime,
    Day,
    Week,
}

impl Ranking {
    /// Converts a Slint tab index into a chat ranking mode.
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Day,
            2 => Self::Week,
            _ => Self::AllTime,
        }
    }

    /// Returns the Slint tab index for this ranking mode.
    pub fn to_index(self) -> i32 {
        match self {
            Self::AllTime => 0,
            Self::Day => 1,
            Self::Week => 2,
        }
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub enum EstimatePeriod {
    #[default]
    Total,
    Hourly,
    Daily,
}

impl EstimatePeriod {
    /// Converts a Slint tab index into an estimate aggregation period.
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Hourly,
            2 => Self::Daily,
            _ => Self::Total,
        }
    }

    /// Returns the Slint tab index for this estimate period.
    pub fn to_index(self) -> i32 {
        match self {
            Self::Total => 0,
            Self::Hourly => 1,
            Self::Daily => 2,
        }
    }
}

pub enum Action {
    Chat(i32),
    Quota(i32),
    Overview,
    Range(bool),
    Group,
    Rank(Ranking),
    EstimatePeriod(EstimatePeriod),
}

pub type WindowId = (String, String, String, String);

#[derive(Default)]
pub struct State {
    pub data: Dashboard,
    pub chat: Option<ChatId>,
    quota: Option<WindowId>,
    pub long_range: bool,
    pub by_type: bool,
    ranking: Ranking,
    estimate_period: EstimatePeriod,
    chats: Vec<ChatId>,
    limits: Vec<WindowId>,
}

/// Builds a Slint list from a completed view snapshot.
pub fn list<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

/// Returns counts in the order used by the chart's color legend.
pub fn categories(tokens: Tokens) -> [i64; 5] {
    [
        tokens.cache_read,
        tokens.input,
        tokens.output,
        tokens.cache_write,
        tokens.reasoning,
    ]
}

/// Formats a count to fit on chart axes and in narrow table columns.
pub fn compact(count: i64) -> String {
    for (scale, suffix) in [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "K")] {
        if count >= scale {
            return format!("{:.1}{suffix}", count as f64 / scale as f64);
        }
    }
    count.to_string()
}

/// Formats a local timestamp and preserves missing dates.
pub fn date(ms: i64, pattern: &str) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|time| time.with_timezone(&Local).format(pattern).to_string())
        .unwrap_or_default()
}

impl State {
    /// Opens the overview with thirty completed days of history.
    pub fn overview() -> Self {
        Self {
            long_range: true,
            ..Self::default()
        }
    }

    /// Applies a control change while preserving the selected chat across background refreshes.
    pub fn select(&mut self, action: Action) {
        match action {
            Action::Chat(index) => {
                self.chat = usize::try_from(index)
                    .ok()
                    .and_then(|idx| self.chats.get(idx))
                    .cloned();
                self.quota = None;
                self.long_range = false;
            }
            Action::Quota(index) => {
                self.quota = usize::try_from(index)
                    .ok()
                    .and_then(|idx| self.limits.get(idx))
                    .cloned();
                self.chat = None;
            }
            Action::Overview => {
                self.chat = None;
                self.quota = None;
            }
            Action::Range(value) => self.long_range = value,
            Action::Group => self.by_type = !self.by_type,
            Action::Rank(ranking) => self.ranking = ranking,
            Action::EstimatePeriod(period) => self.estimate_period = period,
        }
    }

    /// Recomputes the dashboard for a new snapshot or a different selection.
    pub fn render(&mut self, window: &DemoWindow) {
        let now = Utc::now();
        window.set_detail(self.chat.is_some());
        window.set_ranking(self.ranking.to_index());
        window.set_long_range(self.long_range);
        window.set_by_model(!self.by_type);
        self.render_chats(window, now);
        self.render_quota_and_chart(window, now);
        self.render_estimates(window);
    }
}
