use super::{State, WindowId, date, list};
use crate::{DemoWindow, Limit, chart};
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;
use token_tracker_protocol::dashboard::QuotaPoint;

impl State {
    /// Updates account windows and displays the chart for the selected scope.
    pub(super) fn render_quota_and_chart(&mut self, window: &DemoWindow, now: DateTime<Utc>) {
        let mut groups: BTreeMap<WindowId, Vec<&QuotaPoint>> = BTreeMap::new();
        for point in &self.data.quota {
            groups
                .entry((
                    point.provider.clone(),
                    point.account.clone(),
                    point.limit.clone(),
                    point.window.clone(),
                ))
                .or_default()
                .push(point);
        }

        self.limits = groups.keys().cloned().collect();
        let mut limits = Vec::new();
        for points in groups.values() {
            let Some(latest) = points.last() else {
                continue;
            };
            limits.push(Limit {
                title: format!("{}  ·  {}", latest.provider, latest.window).into(),
                account: format!(
                    "{} {} · Sampled {}",
                    latest.account,
                    latest.limit,
                    date(latest.time_ms, "%b %d %H:%M")
                )
                .into(),
                percent: format!("{:.0}%", latest.used).into(),
                used: (latest.used / 100.0) as f32,
                reset: latest
                    .reset_ms
                    .map_or_else(
                        || "Reset time unavailable".into(),
                        |ms| format!("Resets {}", date(ms, "%b %d, %H:%M")),
                    )
                    .into(),
            });
        }
        window.set_limits(list(limits));

        let selected = self
            .quota
            .as_ref()
            .and_then(|key| groups.get(key))
            .filter(|points| !points.is_empty());
        window.set_quota_mode(selected.is_some());
        if let Some(points) = selected
            && let Some(latest) = points.last()
        {
            window.set_heading(format!("{} subscription", latest.provider).into());
            window.set_context(
                format!(
                    "{}  /  {} window  /  Account-wide quota",
                    latest.account, latest.window
                )
                .into(),
            );
            window.set_quota_used(format!("{:.0}%", latest.used).into());
            window.set_quota_remaining(format!("{:.0}%", 100.0 - latest.used).into());
            window.set_quota_reset(
                latest
                    .reset_ms
                    .map(|ms| date(ms, "%b %d, %H:%M"))
                    .unwrap_or_else(|| "—".into())
                    .into(),
            );
            window.set_quota_sampled(format!("Sampled {}", date(latest.time_ms, "%H:%M")).into());
            chart::quota(window, points);
        } else {
            chart::usage(window, self, now);
        }
    }
}
