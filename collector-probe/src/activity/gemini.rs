use super::{classify_tool, extract_path_arg};
use serde::Deserialize;
use std::{fs, path::Path};

/// Cap full-JSON parsing for Gemini session files so large transcripts stay lightweight.
const MAX_GEMINI_JSON_BYTES: u64 = 512 * 1024;

#[derive(Deserialize)]
struct GeminiSession {
    #[serde(default)]
    messages: Vec<GeminiMessage>,
}

#[derive(Deserialize)]
struct GeminiMessage {
    #[serde(rename = "type")]
    kind: Option<String>,
    content: Option<serde_json::Value>,
    #[serde(rename = "toolCalls", default)]
    tool_calls: Vec<GeminiToolCall>,
}

#[derive(Deserialize)]
struct GeminiToolCall {
    name: Option<String>,
    status: Option<String>,
    args: Option<serde_json::Value>,
}

/// Extracts live activity from the latest message of a Gemini CLI session JSON file.
pub fn detect(path: &Path) -> Option<String> {
    let len = fs::metadata(path).ok()?.len();
    if len == 0 || len > MAX_GEMINI_JSON_BYTES {
        return None;
    }
    let raw = fs::read_to_string(path).ok()?;
    let session: GeminiSession = serde_json::from_str(&raw).ok()?;
    let last = session.messages.last()?;

    match last.kind.as_deref() {
        Some("user") => Some("Thinking".into()),
        Some("gemini" | "model") => {
            if let Some(call) = last.tool_calls.last()
                && !matches!(
                    call.status.as_deref(),
                    Some("success" | "error" | "cancelled")
                )
            {
                let name = call.name.as_deref().unwrap_or("tool");
                let target = call.args.as_ref().and_then(extract_path_arg);
                return Some(classify_tool(name, target));
            }
            if has_non_empty_content(last.content.as_ref()) {
                Some("Waiting for input".into())
            } else {
                Some("Thinking".into())
            }
        }
        _ => None,
    }
}

/// Returns true when a Gemini message carries non-empty text content.
fn has_non_empty_content(content: Option<&serde_json::Value>) -> bool {
    match content {
        Some(serde_json::Value::String(s)) => !s.trim().is_empty(),
        Some(serde_json::Value::Array(items)) => !items.is_empty(),
        _ => false,
    }
}
