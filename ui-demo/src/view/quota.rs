use super::{State, WindowId, date, list};
use crate::{DemoWindow, Limit, chart};
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;
use token_tracker_protocol::dashboard::{QuotaPoint, SubscriptionValue};

/// Formats the extrapolated full-window and optional monthly subscription value for display.
fn format_subscription_value(value: &SubscriptionValue) -> String {
    match value.monthly_usd {
        Some(monthly) => format!(
            "${:.0}/{}  ·  ${:.0}/mo",
            value.full_window_usd, value.window, monthly
        ),
        None => format!("${:.0}/{}", value.full_window_usd, value.window),
    }
}

/// Formats either the low-confidence warning or the observed sample coverage summary.
fn format_subscription_note(value: &SubscriptionValue) -> String {
    if let Some(ref warning) = value.warning {
        return warning.clone();
    }
    match value.correlation {
        Some(r) => format!(
            "{:.1}% observed (${:.2}, r={:.2})",
            value.observed_points, value.observed_usd, r
        ),
        None => format!(
            "{:.1}% observed (${:.2}, {} samples)",
            value.observed_points, value.observed_usd, value.sample_count
        ),
    }
}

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

        let values: BTreeMap<WindowId, &SubscriptionValue> = self
            .data
            .subscription_values
            .iter()
            .map(|value| {
                (
                    (
                        value.provider.clone(),
                        value.account.clone(),
                        value.limit.clone(),
                        value.window.clone(),
                    ),
                    value,
                )
            })
            .collect();

        self.limits = groups.keys().cloned().collect();
        let mut limits = Vec::new();
        for (key, points) in &groups {
            let Some(latest) = points.last() else {
                continue;
            };
            let sub_value = values.get(key).copied();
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
                value: sub_value
                    .map(|v| format!("Est. {}", format_subscription_value(v)))
                    .unwrap_or_default()
                    .into(),
                warning: sub_value
                    .and_then(|v| v.warning.clone())
                    .unwrap_or_default()
                    .into(),
            });
        }
        window.set_limits(list(limits));

        let selected = self
            .quota
            .as_ref()
            .and_then(|key| groups.get(key).map(|points| (key, points)))
            .filter(|(_, points)| !points.is_empty());
        window.set_quota_mode(selected.is_some());
        if let Some((key, points)) = selected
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

            if let Some(sub_value) = values.get(key).copied() {
                window.set_quota_value(format_subscription_value(sub_value).into());
                window.set_quota_value_note(format_subscription_note(sub_value).into());
                window.set_quota_value_warn(sub_value.warning.is_some());
            } else {
                window.set_quota_value("—".into());
                window.set_quota_value_note("Need paired quota + usage samples".into());
                window.set_quota_value_warn(false);
            }

            chart::quota(window, points);
        } else {
            chart::usage(window, self, now);
        }
    }
}
