use super::{classify_tool, extract_path_arg, read_tail_lines};
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize)]
struct AgyEntry {
    #[serde(rename = "type")]
    kind: Option<String>,
    status: Option<String>,
    #[serde(default)]
    tool_calls: Vec<AgyToolCall>,
}

#[derive(Deserialize)]
struct AgyToolCall {
    name: String,
    args: Option<serde_json::Value>,
}

/// Extracts live activity from the tail of an Antigravity `transcript.jsonl` file.
pub fn detect(path: &Path) -> Option<String> {
    let lines = read_tail_lines(path)?;
    for line in lines.iter().rev() {
        let Ok(entry) = serde_json::from_str::<AgyEntry>(line) else {
            continue;
        };
        match entry.kind.as_deref() {
            Some("PLANNER_RESPONSE") => {
                if let Some(call) = entry.tool_calls.last() {
                    let target = call.args.as_ref().and_then(extract_path_arg);
                    return Some(classify_tool(&call.name, target));
                }
                if entry.status.as_deref() == Some("DONE") {
                    return Some("Waiting for input".into());
                }
                return Some("Thinking".into());
            }
            Some("USER_INPUT" | "GENERIC") => return Some("Thinking".into()),
            _ => {}
        }
    }
    None
}
