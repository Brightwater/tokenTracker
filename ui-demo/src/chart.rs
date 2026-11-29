use crate::{
    Bar, DemoWindow,
    view::{State, categories, compact, date, list},
};
use chrono::{DateTime, Duration, Local, Utc};
use std::collections::BTreeMap;
use token_tracker_protocol::{Tokens, dashboard::QuotaPoint};

/// Creates consistently scaled bar segments and labels for an interactive bucket.
fn bar(label: String, value: String, parts: [i64; 5], scale: f64) -> Bar {
    let [first, second, third, fourth, fifth] = parts.map(|count| (count as f64 / scale) as f32);
    Bar {
        label: label.into(),
        value: value.into(),
        first,
        second,
        third,
        fourth,
        fifth,
    }
}

/// Plots the latest reported samples for a single account and quota window.
pub fn quota(window: &DemoWindow, points: &[&QuotaPoint]) {
    let Some(newest) = points.last() else {
        return;
    };
    window.set_chart_name(format!("{} · {} history", newest.provider, newest.window).into());
    window.set_chart_note(
        format!(
            "{} · Last {} observations, in sample order",
            newest.account,
            points.len()
        )
        .into(),
    );
    window.set_chart_empty("".into());
    window.set_ticks(list(vec!["100%".into(), "50%".into(), "0%".into()]));
    window.set_legend(list(vec!["Quota used".into()]));
    window.set_bars(list(
        points
            .iter()
            .map(|point| {
                bar(
                    date(point.time_ms, "%b %d %H:%M"),
                    format!("{:.1}% used", point.used),
                    [(point.used * 100.0).round() as i64, 0, 0, 0, 0],
                    10_000.0,
                )
            })
            .collect(),
    ));
}

/// Builds a time-aligned chart from completed daily totals or observed growth in a selected chat.
pub fn usage(window: &DemoWindow, state: &State, now: DateTime<Utc>) {
    let hourly = state.chat.is_some() && !state.long_range;
    let bucket_count = if hourly {
        24
    } else if state.long_range {
        30
    } else {
        7
    };
    let end_day =
        now.with_timezone(&Local).date_naive() - Duration::days(i64::from(state.chat.is_none()));
    let end_hour = now.timestamp_millis().div_euclid(3_600_000);
    let mut buckets: Vec<BTreeMap<&str, [i64; 5]>> = vec![BTreeMap::new(); bucket_count];

    let mut add_bucket = |age: i64, model, tokens: Tokens| {
        if age < 0 || age >= bucket_count as i64 {
            return;
        }
        let bucket = &mut buckets[bucket_count - 1 - age as usize];
        let parts = bucket.entry(model).or_default();
        for (part, count) in parts.iter_mut().zip(categories(tokens)) {
            *part += count;
        }
    };

    if let Some(chat) = &state.chat {
        for row in state.data.activity.iter().filter(|row| &row.chat == chat) {
            if let Some(time) = DateTime::from_timestamp_millis(row.hour_ms) {
                let age = if hourly {
                    end_hour - row.hour_ms.div_euclid(3_600_000)
                } else {
                    (end_day - time.with_timezone(&Local).date_naive()).num_days()
                };
                add_bucket(age, row.model.as_str(), row.tokens);
            }
        }
    } else {
        for row in &state.data.days {
            if let Ok(day) = chrono::NaiveDate::parse_from_str(&row.date, "%Y-%m-%d") {
                add_bucket((end_day - day).num_days(), row.model.as_str(), row.tokens);
            }
        }
    }

    let mut totals = BTreeMap::new();
    for bucket in &buckets {
        for (&name, parts) in bucket {
            *totals.entry(name).or_insert(0i64) += parts.iter().sum::<i64>();
        }
    }
    let mut models: Vec<_> = totals.into_iter().collect();
    models.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    let top_models: Vec<_> = models.iter().take(3).map(|entry| entry.0).collect();

    let mut legend = if state.by_type {
        vec!["Cache read", "Input", "Output", "Cache write", "Reasoning"]
    } else {
        top_models.clone()
    };
    if !state.by_type && models.len() > 3 {
        legend.push("Other");
    }
    window.set_legend(list(legend.into_iter().map(Into::into).collect()));

    let peak = buckets
        .iter()
        .map(|bucket| bucket.values().flatten().sum::<i64>())
        .max()
        .unwrap_or(0);
    let magnitude = 10f64.powf((peak.max(1) as f64).log10().floor());
    let scale = [1., 1.5, 2., 3., 4., 5., 6., 8., 10.]
        .into_iter()
        .map(|factor| factor * magnitude)
        .find(|&limit| limit >= peak as f64)
        .unwrap_or(peak.max(1) as f64);

    let mut bars = Vec::new();
    for (index, bucket) in buckets.iter().enumerate() {
        let mut parts = [0; 5];
        for (model, values) in bucket {
            if state.by_type {
                for (part, value) in parts.iter_mut().zip(values) {
                    *part += value;
                }
            } else {
                let slot = top_models
                    .iter()
                    .position(|name| name == model)
                    .unwrap_or(3);
                parts[slot] += values.iter().sum::<i64>();
            }
        }
        let age = (bucket_count - 1 - index) as i64;
        let label = if hourly {
            date((end_hour - age) * 3_600_000, "%H:%M")
        } else {
            (end_day - Duration::days(age)).format("%b %d").to_string()
        };
        bars.push(bar(
            label,
            format!("{} tokens", compact(parts.iter().sum())),
            parts,
            scale,
        ));
    }

    window.set_chart_name(
        if state.chat.is_some() {
            "Chat token growth"
        } else {
            "Token history"
        }
        .into(),
    );
    window.set_chart_note(
        if hourly {
            "Observed growth by hour"
        } else if state.chat.is_some() {
            "Observed growth by day"
        } else {
            "Completed days · All clients"
        }
        .into(),
    );
    window.set_chart_empty(
        if peak == 0 {
            "No recorded usage in this period"
        } else {
            ""
        }
        .into(),
    );
    window.set_ticks(list(
        [scale, scale / 2.0, 0.0]
            .map(|value| compact(value as i64).into())
            .to_vec(),
    ));
    window.set_bars(list(bars));
}
