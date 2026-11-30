mod antigravity;
mod claude;
mod codex;
mod gemini;
mod opencode;

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

/// Only tail transcripts modified within this window so historical sessions cost zero file I/O.
pub const ACTIVE_TAIL_WINDOW_MS: i64 = 5 * 60 * 1000;

/// Maximum bytes read from the end of a JSONL transcript when detecting live activity.
const MAX_TAIL_BYTES: u64 = 32 * 1024;

/// Detects a concise, privacy-safe live activity label from the tail of one active session transcript.
pub fn detect(client: &str, path: &Path) -> Option<String> {
    let lower = client.to_ascii_lowercase();
    if lower.contains("antigravity") {
        antigravity::detect(path)
    } else if lower.contains("claude") {
        claude::detect(path)
    } else if lower.contains("codex") {
        codex::detect(path)
    } else if lower.contains("gemini") {
        gemini::detect(path)
    } else if lower.contains("opencode") {
        opencode::detect(path)
    } else {
        None
    }
}

/// Reads at most the final `MAX_TAIL_BYTES` of `path` and drops any partial leading line.
pub(super) fn read_tail_lines(path: &Path) -> Option<Vec<String>> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    let start = len.saturating_sub(MAX_TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;

    let mut bytes = Vec::with_capacity((len - start) as usize);
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);

    let slice = if start > 0 {
        text.split_once('\n').map(|(_, rest)| rest).unwrap_or("")
    } else {
        text.as_ref()
    };
    let lines: Vec<String> = slice
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    if lines.is_empty() { None } else { Some(lines) }
}

/// Maps a raw CLI tool name and optional target path into one of the standard activity labels.
pub(super) fn classify_tool(raw_name: &str, target_path: Option<&str>) -> String {
    let tool = normalize_tool_name(raw_name);
    let lower = tool.to_ascii_lowercase();

    if is_waiting_tool(&lower) {
        return "Waiting for input".into();
    }
    if is_edit_tool(&lower) {
        return match target_path.and_then(short_filename) {
            Some(file) => format!("Editing {file}"),
            None => "Editing files".into(),
        };
    }
    if is_read_tool(&lower) {
        return match target_path.and_then(short_filename) {
            Some(file) => format!("Reading {file}"),
            None => format!("Running {tool}"),
        };
    }
    if is_shell_tool(&lower) {
        return "Running command".into();
    }
    format!("Running {tool}")
}

/// Extracts a clean file basename from a raw or quoted path argument.
pub(super) fn short_filename(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() {
        return None;
    }
    let name = Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(trimmed);
    let clean = name.trim();
    if clean.is_empty() || clean.len() > 48 {
        None
    } else {
        Some(clean.to_owned())
    }
}

/// Extracts a file path argument from a JSON object using common CLI parameter names.
pub(super) fn extract_path_arg(value: &serde_json::Value) -> Option<&str> {
    const KEYS: &[&str] = &[
        "file_path",
        "filePath",
        "path",
        "Path",
        "target_file",
        "TargetFile",
        "notebook_path",
        "filename",
    ];
    let obj = value.as_object()?;
    for key in KEYS {
        if let Some(raw) = obj.get(*key).and_then(|v| v.as_str())
            && !raw.trim().is_empty()
        {
            return Some(raw);
        }
    }
    None
}

/// Strips verbose namespace prefixes (`default_api:`, `mcp__server__`) from tool names.
fn normalize_tool_name(raw: &str) -> String {
    let stripped = raw.rsplit(':').next().unwrap_or(raw);
    let stripped = stripped.rsplit("__").next().unwrap_or(stripped);
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        "tool".into()
    } else {
        trimmed.to_owned()
    }
}

/// Returns true for tools that pause and ask the user for input or confirmation.
fn is_waiting_tool(lower: &str) -> bool {
    matches!(
        lower,
        "ask_question" | "askuserquestion" | "request_user_input" | "notify_user"
    )
}

/// Returns true for tools that create, modify, or patch files.
fn is_edit_tool(lower: &str) -> bool {
    matches!(
        lower,
        "edit"
            | "edit_file"
            | "write"
            | "write_file"
            | "write_to_file"
            | "multiedit"
            | "notebookedit"
            | "apply_patch"
            | "patch"
            | "replace_file_content"
            | "multi_replace_file_content"
    )
}

/// Returns true for tools that read files directly.
fn is_read_tool(lower: &str) -> bool {
    matches!(lower, "read" | "read_file" | "view_file" | "cat")
}

/// Returns true for shell and command execution tools.
fn is_shell_tool(lower: &str) -> bool {
    matches!(
        lower,
        "bash"
            | "shell"
            | "run_command"
            | "run_shell_command"
            | "exec_command"
            | "terminal"
            | "execute_command"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn classifies_common_tools_and_filenames() {
        assert_eq!(
            classify_tool("edit_file", Some("/home/user/repo/overview.slint")),
            "Editing overview.slint"
        );
        assert_eq!(
            classify_tool("default_api:run_command", None),
            "Running command"
        );
        assert_eq!(
            classify_tool("Read", Some("\"/tmp/main.rs\"")),
            "Reading main.rs"
        );
        assert_eq!(classify_tool("AskUserQuestion", None), "Waiting for input");
        assert_eq!(
            classify_tool("mcp__github__search_web", None),
            "Running search_web"
        );
    }

    #[test]
    fn detects_antigravity_claude_codex_gemini_and_opencode_activities() {
        let dir = tempfile::tempdir().expect("tempdir");

        let agy = dir.path().join("transcript.jsonl");
        fs::write(
            &agy,
            r#"{"type":"USER_INPUT","status":"DONE"}
{"type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"edit_file","args":{"Path":"\"/repo/ui/overview.slint\""}}]}"#,
        )
        .expect("write agy");
        assert_eq!(
            detect("antigravity-cli", &agy).as_deref(),
            Some("Editing overview.slint")
        );

        let claude = dir.path().join("claude.jsonl");
        fs::write(
            &claude,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"cargo test"}}]}}"#,
        )
        .expect("write claude");
        assert_eq!(
            detect("claude", &claude).as_deref(),
            Some("Running command")
        );

        let codex = dir.path().join("rollout-2026-11-30.jsonl");
        fs::write(
            &codex,
            r#"{"type":"response_item","payload":{"type":"function_call","name":"apply_patch","arguments":"{\"file_path\":\"src/lib.rs\"}"}}"#,
        )
        .expect("write codex");
        assert_eq!(detect("codex", &codex).as_deref(), Some("Editing lib.rs"));

        let gemini = dir.path().join("session.json");
        fs::write(
            &gemini,
            r#"{"messages":[{"type":"user","content":"hi"},{"type":"gemini","content":"done"}]}"#,
        )
        .expect("write gemini");
        assert_eq!(
            detect("gemini", &gemini).as_deref(),
            Some("Waiting for input")
        );

        let opencode = dir.path().join("msg.json");
        fs::write(
            &opencode,
            r#"{"role":"assistant","tool":"edit","state":{"status":"running","input":{"filePath":"src/app.rs"}}}"#,
        )
        .expect("write opencode");
        assert_eq!(
            detect("opencode", &opencode).as_deref(),
            Some("Editing app.rs")
        );
    }
}
