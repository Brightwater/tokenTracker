use super::{classify_tool, extract_path_arg};
use serde::Deserialize;
use std::{fs, path::Path};

/// Cap OpenCode JSON message/part reads to keep per-scan I/O tiny.
const MAX_OPENCODE_JSON_BYTES: u64 = 128 * 1024;

#[derive(Deserialize)]
struct OpenCodePart {
    role: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    tool: Option<String>,
    state: Option<OpenCodeToolState>,
}

#[derive(Deserialize)]
struct OpenCodeToolState {
    status: Option<String>,
    input: Option<serde_json::Value>,
}

/// Extracts live activity from an OpenCode JSON message or tool-part file when available.
pub fn detect(path: &Path) -> Option<String> {
    if path.extension().and_then(|e| e.to_str()) != Some("json") {
        return None;
    }
    let len = fs::metadata(path).ok()?.len();
    if len == 0 || len > MAX_OPENCODE_JSON_BYTES {
        return None;
    }
    let raw = fs::read_to_string(path).ok()?;
    let entry: OpenCodePart = serde_json::from_str(&raw).ok()?;

    if let Some(tool) = entry.tool.as_deref() {
        let state = entry.state.as_ref();
        let finished = matches!(
            state.and_then(|s| s.status.as_deref()),
            Some("completed" | "error")
        );
        if !finished {
            let target = state
                .and_then(|s| s.input.as_ref())
                .and_then(extract_path_arg);
            return Some(classify_tool(tool, target));
        }
        return Some("Thinking".into());
    }

    match (entry.role.as_deref(), entry.kind.as_deref()) {
        (Some("user"), _) | (_, Some("reasoning")) => Some("Thinking".into()),
        (Some("assistant"), _) => Some("Waiting for input".into()),
        _ => None,
    }
}
