use chrono::{DateTime, Local, TimeZone, Utc};
use token_tracker_protocol::{RESET_JITTER_MS, Tokens, dashboard::ChatId};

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
        Some(v) => format_usd_exact(v),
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
    let remaining_ms = reset_ms.saturating_sub(now.timestamp_millis());
    if remaining_ms < -RESET_JITTER_MS {
        return "Reset passed · updates on next chat".into();
    }
    let remaining_secs = remaining_ms / 1000;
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

/// Labels a chat with its human-readable title when available, falling back to its session ID.
pub(super) fn chat_name<'a>(chat: &'a ChatId, title: Option<&'a str>) -> &'a str {
    title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(chat.session.as_deref())
        .unwrap_or("Unidentified session")
}

#[cfg(test)]
mod tests {
    use super::format_reset;
    use chrono::{TimeZone, Utc};

    /// Verifies `format_reset` distinguishes imminent resets from stale resets >60s in the past.
    #[test]
    fn format_reset_distinguishes_recent_and_stale_resets() {
        let now = Utc.timestamp_millis_opt(1_800_000_000_000).unwrap();
        let now_ms = now.timestamp_millis();
        assert_eq!(format_reset(Some(now_ms - 30_000), now), "Resetting soon");
        assert_eq!(format_reset(Some(now_ms - 60_000), now), "Resetting soon");
        assert_eq!(
            format_reset(Some(now_ms - 60_001), now),
            "Reset passed · updates on next chat"
        );
        assert_eq!(
            format_reset(Some(now_ms - 300_000), now),
            "Reset passed · updates on next chat"
        );
    }
}
