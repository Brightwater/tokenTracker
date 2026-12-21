use crate::{
    AppWindow, DualLinePoint, Theme,
    view::{
        State, TimeRange,
        buckets::{ChatSummary, format_bucket_labels, physical_chart_size, time_bucket_spec},
        chat_name, list, trend_chart,
    },
};
use chrono::{DateTime, Utc};
use slint::{Global, SharedString};
use std::collections::{HashMap, HashSet};
use token_tracker_protocol::dashboard::{ChatId, QuotaEstimate};

/// Cumulative 30-day quota percentage points burned by a single chat, split by window horizon.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(in crate::view) struct ChatQuotaTotals {
    pub five_h: Option<f64>,
    pub weekly: Option<f64>,
}

/// Distinguishes short-horizon (`5h`) and weekly quota windows for per-chat attribution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum WindowKind {
    FiveHour,
    Weekly,
}

/// Classifies a quota window label into the 5-hour or weekly bucket, ignoring unknown horizons.
fn classify_window(window: &str) -> Option<WindowKind> {
    let lower = window.to_ascii_lowercase();
    if lower.contains("5h") || lower.contains("hour") {
        Some(WindowKind::FiveHour)
    } else if lower.contains("week") || lower.contains("7d") {
        Some(WindowKind::Weekly)
    } else {
        None
    }
}

/// Identifies `(chat, provider, account, window_kind)` groups that have an overall (`limit == ""`) series
/// so per-model sub-limits (e.g. Claude Sonnet/Opus weekly) are not double-counted on top of it.
fn primary_quota_groups(estimates: &[QuotaEstimate]) -> HashSet<(&ChatId, &str, &str, WindowKind)> {
    let mut primaries = HashSet::new();
    for est in estimates {
        let (Some(chat), Some(kind)) = (est.chat.as_ref(), classify_window(&est.window)) else {
            continue;
        };
        if est.limit.is_empty() && est.points.is_finite() && est.points > 0.0 {
            primaries.insert((chat, est.provider.as_str(), est.account.as_str(), kind));
        }
    }
    primaries
}

/// Returns `true` when an estimate row should contribute to per-chat totals without double-counting sub-limits.
fn include_estimate<'a>(
    est: &'a QuotaEstimate,
    primaries: &HashSet<(&'a ChatId, &'a str, &'a str, WindowKind)>,
) -> Option<(&'a ChatId, WindowKind)> {
    let chat = est.chat.as_ref()?;
    let kind = classify_window(&est.window)?;
    if !est.points.is_finite() || est.points <= 0.0 {
        return None;
    }
    if !est.limit.is_empty()
        && primaries.contains(&(chat, est.provider.as_str(), est.account.as_str(), kind))
    {
        return None;
    }
    Some((chat, kind))
}

/// Aggregates cumulative 30-day 5h and weekly quota burn totals for every attributed chat.
pub(in crate::view) fn summarize_chat_quota(
    estimates: &[QuotaEstimate],
) -> HashMap<&ChatId, ChatQuotaTotals> {
    let primaries = primary_quota_groups(estimates);
    let mut totals: HashMap<&ChatId, ChatQuotaTotals> = HashMap::new();

    for est in estimates {
        let Some((chat, kind)) = include_estimate(est, &primaries) else {
            continue;
        };
        let entry = totals.entry(chat).or_default();
        match kind {
            WindowKind::FiveHour => {
                *entry.five_h.get_or_insert(0.0) += est.points;
            }
            WindowKind::Weekly => {
                *entry.weekly.get_or_insert(0.0) += est.points;
            }
        }
    }

    totals
}

/// Formats a percentage value compactly for list badges (e.g. `12%`, `3%`, `0.5%`).
fn format_compact_percent(value: f64) -> String {
    if value >= 10.0 {
        format!("{value:.0}%")
    } else {
        let one_dec = format!("{value:.1}");
        let trimmed = one_dec.strip_suffix(".0").unwrap_or(&one_dec);
        format!("{trimmed}%")
    }
}

/// Formats cumulative 30-day chat quota burn as `x%/y%` (`5hr/week`), using `—` for an absent window.
pub(in crate::view) fn format_quota_badge(totals: &ChatQuotaTotals) -> String {
    match (totals.five_h, totals.weekly) {
        (Some(five_h), Some(weekly)) => format!(
            "{}/{}",
            format_compact_percent(five_h),
            format_compact_percent(weekly),
        ),
        (Some(five_h), None) => format!("{}/—", format_compact_percent(five_h)),
        (None, Some(weekly)) => format!("—/{}", format_compact_percent(weekly)),
        (None, None) => String::new(),
    }
}

impl State {
    /// Builds and renders the selected chat's quota burn over time chart inside the detail pane.
    pub(super) fn render_chat_quota_chart(
        &self,
        window: &AppWindow,
        selected: Option<&ChatSummary<'_>>,
        totals: Option<&ChatQuotaTotals>,
        now: DateTime<Utc>,
    ) {
        let Some(sel) = selected else {
            clear_chat_quota_chart(window, "Select a chat to view quota burn");
            return;
        };

        let primaries = primary_quota_groups(&self.data.estimates);
        let chat_estimates: Vec<(WindowKind, i64, f64)> = self
            .data
            .estimates
            .iter()
            .filter_map(|est| {
                let (chat, kind) = include_estimate(est, &primaries)?;
                (chat == sel.id).then_some((kind, est.hour_ms, est.points))
            })
            .collect();

        if chat_estimates.is_empty() {
            clear_chat_quota_chart(window, "No quota burn recorded in the past 30 days");
            return;
        }

        // Follow the Chats range selector when the chat has points in it; otherwise expand to 30D
        // so older attributed chats still display their quota burn over time.
        let (_, _, requested_cutoff) = time_bucket_spec(self.chat_range, now);
        let effective_range = if chat_estimates
            .iter()
            .any(|(_, hour_ms, _)| *hour_ms >= requested_cutoff)
        {
            self.chat_range
        } else {
            TimeRange::Month
        };

        let (bucket_ms, bucket_count, cutoff_ms) = time_bucket_spec(effective_range, now);
        let current_bucket = now.timestamp_millis().div_euclid(bucket_ms) * bucket_ms;
        let first_bucket = current_bucket - (bucket_count as i64 - 1) * bucket_ms;

        let mut five_h_buckets: HashMap<i64, f64> = HashMap::new();
        let mut weekly_buckets: HashMap<i64, f64> = HashMap::new();
        for &(kind, hour_ms, points) in &chat_estimates {
            if hour_ms < cutoff_ms {
                continue;
            }
            let b_ms = hour_ms.div_euclid(bucket_ms) * bucket_ms;
            if b_ms < first_bucket || b_ms > current_bucket {
                continue;
            }
            match kind {
                WindowKind::FiveHour => *five_h_buckets.entry(b_ms).or_insert(0.0) += points,
                WindowKind::Weekly => *weekly_buckets.entry(b_ms).or_insert(0.0) += points,
            }
        }

        let has_five_h = !five_h_buckets.is_empty();
        let has_weekly = !weekly_buckets.is_empty();
        if !has_five_h && !has_weekly {
            clear_chat_quota_chart(window, "No quota burn recorded in this period");
            return;
        }

        let max_burn = five_h_buckets
            .values()
            .chain(weekly_buckets.values())
            .copied()
            .fold(0.0_f64, f64::max);
        let y_max = trend_chart::nice_percent_ceiling(max_burn);
        let y_ticks: Vec<SharedString> = trend_chart::percent_y_ticks(y_max)
            .into_iter()
            .map(SharedString::from)
            .collect();

        let stride = (bucket_count / 5).max(1);
        let mut points = Vec::with_capacity(bucket_count);
        let mut primary_coords = Vec::with_capacity(if has_five_h { bucket_count } else { 0 });
        let mut secondary_coords = Vec::with_capacity(if has_weekly { bucket_count } else { 0 });

        for idx in 0..bucket_count {
            let b_ms = first_bucket + idx as i64 * bucket_ms;
            let (label, full_date) =
                format_bucket_labels(b_ms, effective_range, idx, bucket_count, stride);
            let (x_frac, _) = trend_chart::point_coords(idx, bucket_count, 0.0, 1.0);

            let (y1_frac, primary_text) = if has_five_h {
                let val = five_h_buckets.get(&b_ms).copied().unwrap_or(0.0);
                let (_, y) = trend_chart::point_coords(idx, bucket_count, val, y_max);
                primary_coords.push((x_frac, y));
                (y, format!("{val:.1}%"))
            } else {
                (-1.0, String::new())
            };

            let (y2_frac, secondary_text) = if has_weekly {
                let val = weekly_buckets.get(&b_ms).copied().unwrap_or(0.0);
                let (_, y) = trend_chart::point_coords(idx, bucket_count, val, y_max);
                secondary_coords.push((x_frac, y));
                (y, format!("{val:.1}%"))
            } else {
                (-1.0, String::new())
            };

            points.push(DualLinePoint {
                label: label.into(),
                full_date: full_date.into(),
                primary_text: primary_text.into(),
                secondary_text: secondary_text.into(),
                x_frac,
                y1_frac,
                y2_frac,
            });
        }

        let (phys_w, phys_h, dpr) = physical_chart_size(window, self.chat_chart_size);
        let theme_mode = Theme::get(window).get_mode();
        let image = trend_chart::render_dual_line_image(
            &primary_coords,
            &secondary_coords,
            theme_mode,
            phys_w,
            phys_h,
            dpr,
        );

        let bucket_desc = match effective_range {
            TimeRange::Day => "hourly % burned",
            TimeRange::Week => "6h % burned",
            TimeRange::Month | TimeRange::All => "daily % burned",
        };
        let title = chat_name(sel.id, sel.title);
        let total_badge = totals.map(format_quota_badge).unwrap_or_default();
        let subtitle = if total_badge.is_empty() {
            format!("{title} · {} · {bucket_desc}", effective_range.label())
        } else {
            format!(
                "{title} · {} · {bucket_desc} · 30d (5hr/week): {total_badge}",
                effective_range.label()
            )
        };

        window.set_chat_detail_quota_primary_label(if has_five_h { "5h" } else { "" }.into());
        window.set_chat_detail_quota_secondary_label(if has_weekly { "weekly" } else { "" }.into());
        window.set_chat_detail_quota_subtitle(subtitle.into());
        window.set_chat_detail_quota_image(image);
        window.set_chat_detail_quota_points(list(points));
        window.set_chat_detail_quota_y_ticks(list(y_ticks));
    }
}

/// Resets the detail-pane quota chart properties when no quota history is available for the selected chat.
fn clear_chat_quota_chart(window: &AppWindow, subtitle: &str) {
    window.set_chat_detail_quota_primary_label("".into());
    window.set_chat_detail_quota_secondary_label("".into());
    window.set_chat_detail_quota_subtitle(subtitle.into());
    window.set_chat_detail_quota_image(slint::Image::default());
    window.set_chat_detail_quota_points(list(Vec::new()));
    window.set_chat_detail_quota_y_ticks(list(Vec::new()));
}

#[cfg(test)]
mod tests {
    use super::{ChatQuotaTotals, format_quota_badge, summarize_chat_quota};
    use token_tracker_protocol::dashboard::{ChatId, QuotaEstimate};

    /// Creates a minimal `QuotaEstimate` fixture for testing per-chat aggregation.
    fn estimate(chat: Option<&ChatId>, limit: &str, window: &str, points: f64) -> QuotaEstimate {
        QuotaEstimate {
            provider: "Antigravity".into(),
            account: "Gemini Models".into(),
            limit: limit.into(),
            window: window.into(),
            hour_ms: 1_700_000_000_000,
            chat: chat.cloned(),
            points,
        }
    }

    /// Verifies cumulative 30-day aggregation, sub-limit deduplication, and `x%5h/y%week` badge formatting.
    #[test]
    fn summarizes_per_chat_quota_and_formats_badge() {
        let chat_a = ChatId {
            collector: "desktop".into(),
            client: "antigravity-cli".into(),
            session: Some("chat-a".into()),
        };
        let chat_b = ChatId {
            collector: "desktop".into(),
            client: "claude".into(),
            session: Some("chat-b".into()),
        };

        let estimates = vec![
            estimate(Some(&chat_a), "", "5h", 8.4),
            estimate(Some(&chat_a), "", "5h", 4.1),
            estimate(Some(&chat_a), "", "weekly", 3.0),
            // Per-model sub-limit on the same (chat, provider, account, window) must not double-count.
            estimate(Some(&chat_a), "sonnet", "weekly", 3.0),
            // Unattributed quota is ignored.
            estimate(None, "", "5h", 50.0),
            // Single-window chat.
            estimate(Some(&chat_b), "", "weekly", 0.6),
        ];

        let summary = summarize_chat_quota(&estimates);
        let a = summary.get(&chat_a).expect("chat_a totals");
        assert!((a.five_h.unwrap() - 12.5).abs() < 1e-9);
        assert!((a.weekly.unwrap() - 3.0).abs() < 1e-9);
        assert_eq!(format_quota_badge(a), "12%/3%");

        let b = summary.get(&chat_b).expect("chat_b totals");
        assert_eq!(b.five_h, None);
        assert!((b.weekly.unwrap() - 0.6).abs() < 1e-9);
        assert_eq!(format_quota_badge(b), "—/0.6%");

        assert_eq!(format_quota_badge(&ChatQuotaTotals::default()), "");
    }
}
