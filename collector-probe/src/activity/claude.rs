use super::{classify_tool, extract_path_arg, read_tail_lines};
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize)]
struct ClaudeEntry {
    #[serde(rename = "type")]
    kind: Option<String>,
    message: Option<ClaudeMessage>,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    stop_reason: Option<String>,
    content: Option<serde_json::Value>,
}

/// Extracts live activity from the tail of a Claude Code session JSONL file.
pub fn detect(path: &Path) -> Option<String> {
    let lines = read_tail_lines(path)?;
    for line in lines.iter().rev() {
        let Ok(entry) = serde_json::from_str::<ClaudeEntry>(line) else {
            continue;
        };
        match entry.kind.as_deref() {
            Some("assistant") => {
                let Some(message) = entry.message else {
                    return Some("Thinking".into());
                };
                if let Some(blocks) = message.content.as_ref().and_then(|v| v.as_array()) {
                    for block in blocks.iter().rev() {
                        match block.get("type").and_then(|v| v.as_str()) {
                            Some("tool_use") => {
                                let name =
                                    block.get("name").and_then(|v| v.as_str()).unwrap_or("tool");
                                let target = block.get("input").and_then(extract_path_arg);
                                return Some(classify_tool(name, target));
                            }
                            Some("thinking") => return Some("Thinking".into()),
                            Some("text") => {
                                if message.stop_reason.as_deref() == Some("tool_use") {
                                    return Some("Thinking".into());
                                }
                                return Some("Waiting for input".into());
                            }
                            _ => {}
                        }
                    }
                }
                return Some("Thinking".into());
            }
            Some("user") => return Some("Thinking".into()),
            _ => {}
        }
    }
    None
}
