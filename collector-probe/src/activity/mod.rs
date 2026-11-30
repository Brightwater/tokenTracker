mod antigravity;
mod claude;
mod codex;
mod gemini;
mod opencode;

use std::{
    collections::HashMap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use token_tracker_protocol::LiveActivity;

/// Only tail transcripts modified within this window so historical sessions cost zero file I/O.
pub const ACTIVE_TAIL_WINDOW_MS: i64 = 5 * 60 * 1000;

/// Maximum bytes read from the end of a JSONL transcript when detecting live activity.
const MAX_TAIL_BYTES: u64 = 32 * 1024;

/// Scans configured client roots for transcripts modified within the live window and extracts their status.
pub fn scan_active_sessions(client_roots: &[(String, PathBuf)], now_ms: i64) -> Vec<LiveActivity> {
    let cutoff_ms = now_ms - ACTIVE_TAIL_WINDOW_MS;
    let mut best_by_session: HashMap<String, (String, i64, PathBuf)> = HashMap::new();

    for (client, root) in client_roots {
        if root.is_dir() {
            walk_recent_transcripts(client, root, cutoff_ms, 0, &mut best_by_session);
        }
    }

    let mut activities: Vec<LiveActivity> = best_by_session
        .into_iter()
        .filter_map(|(session_id, (client, mtime_ms, path))| {
            let status = detect(&client, &path)?;
            Some(LiveActivity {
                client,
                session_id,
                status,
                updated_at_ms: mtime_ms,
            })
        })
        .collect();
    activities.sort_by(|a, b| a.session_id.cmp(&b.session_id));
    activities
}

/// Recursively finds JSON/JSONL transcript files modified at or after `cutoff_ms`.
fn walk_recent_transcripts(
    client: &str,
    dir: &Path,
    cutoff_ms: i64,
    depth: usize,
    found: &mut HashMap<String, (String, i64, PathBuf)>,
) {
    const MAX_DEPTH: usize = 8;
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            walk_recent_transcripts(client, &path, cutoff_ms, depth + 1, found);
        } else if file_type.is_file() && is_transcript_file(client, &path) {
            let Some(mtime_ms) = file_mtime_ms(&path) else {
                continue;
            };
            if mtime_ms < cutoff_ms {
                continue;
            }
            let Some(session_id) = session_id_from_path(client, &path) else {
                continue;
            };
            found
                .entry(session_id)
                .and_modify(|cur| {
                    if mtime_ms > cur.1 {
                        *cur = (client.to_owned(), mtime_ms, path.clone());
                    }
                })
                .or_insert_with(|| (client.to_owned(), mtime_ms, path));
        }
    }
}

/// Infers a session identifier from a transcript file path using each CLI's directory layout.
fn session_id_from_path(client: &str, path: &Path) -> Option<String> {
    let lower = client.to_ascii_lowercase();
    if lower.contains("antigravity") {
        let parts: Vec<&str> = path
            .components()
            .filter_map(|c| c.as_os_str().to_str())
            .collect();
        for window in parts.windows(2) {
            if window[0] == "brain" && !window[1].is_empty() {
                return Some(window[1].to_owned());
            }
        }
        return None;
    }
    if lower.contains("opencode")
        && let Some(parent) = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
        && !matches!(parent, "message" | "part" | "session" | "storage")
    {
        return Some(parent.to_owned());
    }
    path.file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Returns true for compact JSON/JSONL transcript files eligible for live activity tailing.
fn is_transcript_file(client: &str, path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name == "transcript_full.jsonl"
        || name.ends_with("-shm")
        || name.ends_with("-wal")
        || name.ends_with("-journal")
        || name.ends_with(".lock")
    {
        return false;
    }
    let ext = path.extension().and_then(|e| e.to_str());
    let lower = client.to_ascii_lowercase();
    if lower.contains("antigravity") {
        return name == "transcript.jsonl"
            || (ext == Some("jsonl") && !path.components().any(|c| c.as_os_str() == "brain"));
    }
    if lower.contains("claude") || lower.contains("codex") {
        return ext == Some("jsonl");
    }
    matches!(ext, Some("jsonl" | "json"))
}

/// Reads a file's modification time as UTC Unix milliseconds truncated to whole seconds.
fn file_mtime_ms(path: &Path) -> Option<i64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let secs = modified.duration_since(UNIX_EPOCH).ok()?.as_secs();
    i64::try_from(secs).ok().map(|s| s * 1_000)
}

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

    #[test]
    fn scans_antigravity_brain_transcript_and_ignores_message_json() {
        let dir = tempfile::tempdir().expect("tempdir");
        let brain = dir.path().join("brain");
        let logs = brain
            .join("conv-123")
            .join(".system_generated")
            .join("logs");
        let messages = brain
            .join("conv-123")
            .join(".system_generated")
            .join("messages");
        fs::create_dir_all(&logs).expect("mkdir logs");
        fs::create_dir_all(&messages).expect("mkdir messages");

        fs::write(
            logs.join("transcript.jsonl"),
            r#"{"type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"run_command"}]}"#,
        )
        .expect("write transcript");
        fs::write(messages.join("msg.json"), r#"{"ignored":true}"#).expect("write msg");

        let now_ms = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_millis() as i64;
        let found = scan_active_sessions(&[("antigravity-cli".into(), brain)], now_ms);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].session_id, "conv-123");
        assert_eq!(found[0].status, "Running command");
    }
}
