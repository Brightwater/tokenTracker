use super::{normalize_title, read_head_lines};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
};

#[derive(Deserialize)]
struct SessionIndexRow {
    id: Option<String>,
    thread_name: Option<String>,
}

#[derive(Deserialize)]
struct RolloutEntry {
    #[serde(rename = "type")]
    kind: Option<String>,
    payload: Option<RolloutPayload>,
}

#[derive(Deserialize)]
struct RolloutPayload {
    #[serde(rename = "type")]
    kind: Option<String>,
    role: Option<String>,
    message: Option<String>,
    content: Option<serde_json::Value>,
}

/// Loads custom thread names from `~/.codex/session_index.jsonl`, keeping the latest rename per session ID.
pub fn load_session_index(codex_dir: &Path) -> HashMap<String, String> {
    let path = codex_dir.join("session_index.jsonl");
    let Ok(file) = File::open(path) else {
        return HashMap::new();
    };
    let mut titles = HashMap::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(row) = serde_json::from_str::<SessionIndexRow>(&line) else {
            continue;
        };
        if let (Some(id), Some(name)) = (row.id, row.thread_name)
            && let Some(title) = normalize_title(&name)
        {
            titles.insert(id, title);
        }
    }
    titles
}

/// Resolves a Codex `session_id` (either raw UUID or `rollout-...-<uuid>`) against the loaded session index.
pub fn lookup_index_title<'a>(
    session_id: &str,
    index: &'a HashMap<String, String>,
) -> Option<&'a str> {
    if let Some(title) = index.get(session_id) {
        return Some(title.as_str());
    }
    // Codex rollout stems end with the 36-char UUID (`rollout-YYYY-MM-DDTHH-MM-SS-<uuid>`).
    let rest = session_id.strip_prefix("rollout-")?;
    if rest.len() > 20 {
        let uuid_part = &rest[20..];
        if let Some(title) = index.get(uuid_part) {
            return Some(title.as_str());
        }
    }
    None
}

/// Extracts a fallback title from the first user prompt in a Codex `rollout-*.jsonl` file.
pub fn extract_from_rollout(path: &Path) -> Option<String> {
    let lines = read_head_lines(path)?;
    for line in lines {
        let Ok(entry) = serde_json::from_str::<RolloutEntry>(&line) else {
            continue;
        };
        let Some(payload) = entry.payload else {
            continue;
        };
        match (entry.kind.as_deref(), payload.kind.as_deref()) {
            (Some("event_msg"), Some("user_message")) => {
                if let Some(title) = payload.message.as_deref().and_then(normalize_title) {
                    return Some(title);
                }
            }
            (Some("response_item"), Some("message")) if payload.role.as_deref() == Some("user") => {
                if let Some(text) = extract_content_text(payload.content.as_ref())
                    && !is_codex_boilerplate(text)
                    && let Some(title) = normalize_title(text)
                {
                    return Some(title);
                }
            }
            _ => {}
        }
    }
    None
}

/// Pulls the first text string out of a Codex message content value (either string or content-block array).
fn extract_content_text(content: Option<&serde_json::Value>) -> Option<&str> {
    let value = content?;
    if let Some(text) = value.as_str() {
        return Some(text);
    }
    value.as_array()?.iter().find_map(|item| {
        item.get("text")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
    })
}

/// Skips Codex's injected environment/instruction wrapper blocks when scanning `response_item` messages.
fn is_codex_boilerplate(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("<environment_context>")
        || trimmed.starts_with("# AGENTS.md instructions")
        || trimmed.starts_with("<INSTRUCTIONS>")
}
