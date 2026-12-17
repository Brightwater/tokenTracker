use super::{normalize_title, read_head_lines, read_tail_lines};
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize)]
struct ClaudeTitleEntry {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "customTitle")]
    custom_title: Option<String>,
    summary: Option<String>,
    message: Option<ClaudeMessage>,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    content: Option<serde_json::Value>,
}

/// Extracts a Claude Code session title, preferring `/rename` (`custom-title`), then `summary`, then the first user prompt.
pub fn extract_from_session(path: &Path) -> Option<String> {
    if let Some(tail_lines) = read_tail_lines(path) {
        let mut latest_summary: Option<String> = None;
        for line in tail_lines.iter().rev() {
            let Ok(entry) = serde_json::from_str::<ClaudeTitleEntry>(line) else {
                continue;
            };
            match entry.kind.as_deref() {
                Some("custom-title") => {
                    if let Some(title) = entry.custom_title.as_deref().and_then(normalize_title) {
                        return Some(title);
                    }
                }
                Some("summary") if latest_summary.is_none() => {
                    latest_summary = entry.summary.as_deref().and_then(normalize_title);
                }
                _ => {}
            }
        }
        if let Some(summary) = latest_summary {
            return Some(summary);
        }
    }

    let head_lines = read_head_lines(path)?;
    for line in head_lines {
        let Ok(entry) = serde_json::from_str::<ClaudeTitleEntry>(&line) else {
            continue;
        };
        if entry.kind.as_deref() != Some("user") {
            continue;
        }
        let Some(text) = entry
            .message
            .as_ref()
            .and_then(|m| extract_user_text(m.content.as_ref()))
        else {
            continue;
        };
        if is_claude_command_wrapper(text) {
            continue;
        }
        if let Some(title) = normalize_title(text) {
            return Some(title);
        }
    }
    None
}

/// Extracts the first non-empty text string from a Claude Code message content field.
fn extract_user_text(content: Option<&serde_json::Value>) -> Option<&str> {
    let value = content?;
    if let Some(text) = value.as_str() {
        return Some(text);
    }
    value.as_array()?.iter().find_map(|block| {
        if block.get("type").and_then(|v| v.as_str()) == Some("text") {
            block
                .get("text")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
        } else {
            None
        }
    })
}

/// Skips Claude Code internal slash-command metadata lines that precede real user prompts.
fn is_claude_command_wrapper(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("<command-name>")
        || trimmed.starts_with("<local-command-stdout>")
        || trimmed.starts_with("<local-command-caveat>")
}
