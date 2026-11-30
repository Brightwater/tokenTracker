use super::{State, list, relative_time};
use crate::{CollectorRow, DemoWindow};
use chrono::{DateTime, Utc};

impl State {
    /// Populates the Settings collector health list and sidebar online/offline summary.
    pub(super) fn render_settings(&self, window: &DemoWindow, now: DateTime<Utc>) {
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

        let rows: Vec<CollectorRow> = self
            .data
            .collector_statuses
            .iter()
            .map(|c| CollectorRow {
                id: c.collector_id.clone().into(),
                online: c.online,
                status_text: if c.online { "Online" } else { "Offline" }.into(),
                last_seen: relative_time(c.last_seen_at_ms, now).into(),
                chats_text: format!("{} chat{}", c.chats, if c.chats == 1 { "" } else { "s" })
                    .into(),
            })
            .collect();
        window.set_collector_rows(list(rows));
    }
}
