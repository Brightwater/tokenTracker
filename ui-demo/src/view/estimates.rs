use super::{EstimatePeriod, State, date, list};
use crate::{DemoWindow, EstimateRow};
use chrono::{DateTime, Local, NaiveDate};
use std::{cmp::Reverse, collections::BTreeMap};

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum BucketPeriod {
    Total,
    Day(NaiveDate),
    Hour(i64),
}

impl BucketPeriod {
    /// Formats a bucket key using the desktop user's local timezone.
    fn label(self) -> String {
        match self {
            Self::Total => "Last 30 days".to_owned(),
            Self::Hour(hour_ms) => date(hour_ms, "%b %d %H:%M"),
            Self::Day(day) => day.format("%b %d").to_string(),
        }
    }
}

impl State {
    /// Summarizes observed percentage-point increases by window and selected local period.
    pub(super) fn render_estimates(&self, window: &DemoWindow) {
        let mut buckets = BTreeMap::new();
        for sample in &self.data.estimates {
            if self.chat.is_some() && self.chat.as_ref() != sample.chat.as_ref() {
                continue;
            }
            let scope_key = (
                &sample.provider,
                &sample.account,
                &sample.limit,
                &sample.window,
            );
            if self
                .quota
                .as_ref()
                .is_some_and(|(provider, account, limit, window_name)| {
                    (provider, account, limit, window_name) != scope_key
                })
            {
                continue;
            }

            let period = match self.estimate_period {
                EstimatePeriod::Total => BucketPeriod::Total,
                EstimatePeriod::Hourly => BucketPeriod::Hour(sample.hour_ms),
                EstimatePeriod::Daily => {
                    let Some(local_day) = DateTime::from_timestamp_millis(sample.hour_ms)
                        .map(|time| time.with_timezone(&Local).date_naive())
                    else {
                        continue;
                    };
                    BucketPeriod::Day(local_day)
                }
            };

            let (assigned, unknown) = buckets
                .entry((Reverse(period), scope_key))
                .or_insert((0.0, 0.0));
            if sample.chat.is_some() {
                *assigned += sample.points;
            } else {
                *unknown += sample.points;
            }
        }

        let rows = buckets
            .into_iter()
            .map(
                |(
                    (Reverse(period), (provider, account, limit, window_name)),
                    (assigned, unknown),
                )| {
                    EstimateRow {
                        period: period.label().into(),
                        scope: format!("{provider} · {account} · {window_name} {limit}")
                            .trim_end()
                            .into(),
                        assigned: format!("{assigned:.1} pp").into(),
                        unknown: format!("{unknown:.1} pp").into(),
                    }
                },
            )
            .collect();
        window.set_estimate_rows(list(rows));
        window.set_period_index(self.estimate_period.to_index());
    }
}
