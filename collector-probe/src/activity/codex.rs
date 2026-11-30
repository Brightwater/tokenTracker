use super::{classify_tool, extract_path_arg, read_tail_lines};
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize)]
struct CodexEntry {
    #[serde(rename = "type")]
    kind: Option<String>,
    payload: Option<CodexPayload>,
}

#[derive(Deserialize)]
struct CodexPayload {
    #[serde(rename = "type")]
    kind: Option<String>,
    role: Option<String>,
    name: Option<String>,
    arguments: Option<serde_json::Value>,
}

/// Extracts live activity from the tail of a Codex CLI rollout JSONL file.
pub fn detect(path: &Path) -> Option<String> {
    let lines = read_tail_lines(path)?;
    for line in lines.iter().rev() {
        let Ok(entry) = serde_json::from_str::<CodexEntry>(line) else {
            continue;
        };
        let Some(payload) = entry.payload else {
            continue;
        };
        match (entry.kind.as_deref(), payload.kind.as_deref()) {
            (Some("response_item"), Some("function_call" | "custom_tool_call")) => {
                let name = payload.name.as_deref().unwrap_or("tool");
                let target = extract_codex_target(payload.arguments.as_ref());
                return Some(classify_tool(name, target.as_deref()));
            }
            (Some("response_item"), Some("function_call_output" | "reasoning")) => {
                return Some("Thinking".into());
            }
            (Some("response_item"), Some("message")) => {
                return match payload.role.as_deref() {
                    Some("assistant") => Some("Waiting for input".into()),
                    _ => Some("Thinking".into()),
                };
            }
            (Some("event_msg"), Some("agent_reasoning" | "user_message")) => {
                return Some("Thinking".into());
            }
            (Some("event_msg"), Some("agent_message")) => {
                return Some("Waiting for input".into());
            }
            _ => {}
        }
    }
    None
}

/// Parses Codex tool arguments (either a JSON string or JSON object) to find a target file path.
fn extract_codex_target(args: Option<&serde_json::Value>) -> Option<String> {
    let args = args?;
    if let Some(raw_str) = args.as_str() {
        let parsed: serde_json::Value = serde_json::from_str(raw_str).ok()?;
        return extract_path_arg(&parsed).map(str::to_owned);
    }
    extract_path_arg(args).map(str::to_owned)
}
