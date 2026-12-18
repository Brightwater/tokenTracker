mod antigravity;
mod claude;
mod codex;

use crate::watcher;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use token_tracker_protocol::Resume;
use tokscale_core::scanner::ScannerSettings;

const MAX_TITLE_CHARS: usize = 72;
const HEAD_READ_BYTES: usize = 32 * 1024;
const TAIL_READ_BYTES: usize = 32 * 1024;

/// Collects human-readable titles for wanted sessions across Antigravity, Codex, and Claude Code.
pub fn collect_session_titles(
    settings: &ScannerSettings,
    wanted: &HashMap<&str, &str>,
    mtimes: &HashMap<String, i64>,
    remote: &Resume,
) -> HashMap<String, String> {
    let mut titles = HashMap::new();
    if wanted.is_empty() {
        return titles;
    }

    let remote_cache: HashMap<&str, (&str, Option<i64>)> = remote
        .chats
        .iter()
        .filter_map(|c| {
            let sid = c.session_id.as_deref()?;
            let title = c.title.as_deref()?;
            Some((sid, (title, c.source_at_ms)))
        })
        .collect();

    let home = tokscale_core::paths::home_dir();
    let sources = watcher::sources(settings).ok();

    // 1. Sidebar/renamed titles from Antigravity `annotations/<session_id>.pbtxt`.
    let wanted_antigravity: HashSet<&str> = wanted
        .iter()
        .filter(|(_, client)| client.starts_with("antigravity"))
        .map(|(&sid, _)| sid)
        .collect();
    if !wanted_antigravity.is_empty() {
        let annotation_dirs = antigravity_annotation_dirs(sources.as_ref(), home.as_deref());
        let ann_titles = antigravity::load_annotation_titles(&annotation_dirs, &wanted_antigravity);
        titles.extend(ann_titles);
    }

    // 2. Custom `/rename` titles from Codex's `~/.codex/session_index.jsonl`.
    let has_codex = wanted.values().any(|c| c.starts_with("codex"));
    if has_codex && let Some(ref home_dir) = home {
        let codex_index = codex::load_session_index(&home_dir.join(".codex"));
        for (&sid, &client) in wanted {
            if client.starts_with("codex")
                && let Some(title) = codex::lookup_index_title(sid, &codex_index)
            {
                titles.insert(sid.to_owned(), title.to_owned());
            }
        }
    }

    // 3. Reuse unchanged titles from `Resume` to avoid re-reading untouched transcripts.
    let mut need_file_scan: HashMap<&str, &str> = HashMap::new();
    for (&sid, &client) in wanted {
        if titles.contains_key(sid) {
            continue;
        }
        let current_mtime = mtimes.get(sid).copied();
        if let Some(&(cached_title, cached_mtime)) = remote_cache.get(sid)
            && cached_mtime == current_mtime
        {
            titles.insert(sid.to_owned(), cached_title.to_owned());
            continue;
        }
        need_file_scan.insert(sid, client);
    }

    if need_file_scan.is_empty() {
        return titles;
    }

    // 4. Fall back to reading the head/tail of local transcript files for remaining sessions.
    let Some(sources) = sources else {
        return titles;
    };
    let wanted_ids: HashSet<&str> = need_file_scan.keys().copied().collect();
    let mut session_paths: HashMap<String, PathBuf> = HashMap::new();
    for root in sources.roots() {
        if root.is_dir() {
            find_session_paths(root, &wanted_ids, 0, &mut session_paths);
        }
    }

    for (sid, client) in need_file_scan {
        let Some(path) = session_paths.get(sid) else {
            continue;
        };
        let extracted = extract_for_client(client, path);
        if let Some(title) = extracted {
            titles.insert(sid.to_owned(), title);
        } else if let Some(&(cached_title, _)) = remote_cache.get(sid) {
            titles.insert(sid.to_owned(), cached_title.to_owned());
        }
    }

    titles
}

/// Derives Antigravity `annotations/` directories sibling to discovered `conversations` or `brain` roots.
fn antigravity_annotation_dirs(
    sources: Option<&watcher::Sources>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(sources) = sources {
        for (client, root) in sources.client_roots() {
            if !client.starts_with("antigravity") {
                continue;
            }
            let Some(parent) = root.parent() else {
                continue;
            };
            let ann = parent.join("annotations");
            if !dirs.contains(&ann) {
                dirs.push(ann);
            }
        }
    }
    if let Some(home) = home {
        let fallback = home.join(".gemini/antigravity-cli/annotations");
        if !dirs.contains(&fallback) {
            dirs.push(fallback);
        }
    }
    dirs
}

/// Dispatches transcript title extraction to the provider-specific parser for `client`.
fn extract_for_client(client: &str, path: &Path) -> Option<String> {
    if client.starts_with("antigravity") {
        let transcript = if path.is_dir() {
            path.join(".system_generated/logs/transcript.jsonl")
        } else {
            path.to_path_buf()
        };
        antigravity::extract_from_transcript(&transcript)
    } else if client.starts_with("codex") {
        codex::extract_from_rollout(path)
    } else if client.starts_with("claude") {
        claude::extract_from_session(path)
    } else {
        None
    }
}

/// Walks client scan roots to locate the file or directory matching each wanted session ID.
fn find_session_paths(
    dir: &Path,
    wanted: &HashSet<&str>,
    depth: usize,
    found: &mut HashMap<String, PathBuf>,
) {
    const MAX_DEPTH: usize = 8;
    if depth > MAX_DEPTH || found.len() == wanted.len() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if ft.is_dir() {
            if let Some(name) = entry.file_name().to_str()
                && wanted.contains(name)
            {
                let transcript = path.join(".system_generated/logs/transcript.jsonl");
                if transcript.is_file() {
                    found.insert(name.to_owned(), transcript);
                    continue;
                }
            }
            find_session_paths(&path, wanted, depth + 1, found);
        } else if ft.is_file()
            && path.extension().and_then(|e| e.to_str()) == Some("jsonl")
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && wanted.contains(stem)
        {
            found.insert(stem.to_owned(), path);
        }
    }
}

/// Cleans a raw title or first-prompt string into a single concise display line.
pub(super) fn normalize_title(raw: &str) -> Option<String> {
    let first_line = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
    let collapsed: String = first_line.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let mut chars = collapsed.chars();
    let truncated: String = chars.by_ref().take(MAX_TITLE_CHARS).collect();
    if chars.next().is_some() {
        Some(format!("{}…", truncated.trim_end()))
    } else {
        Some(truncated)
    }
}

/// Reads up to the first 32 KiB of a JSONL file as UTF-8 lines.
pub(super) fn read_head_lines(path: &Path) -> Option<Vec<String>> {
    let mut file = File::open(path).ok()?;
    let mut buf = vec![0u8; HEAD_READ_BYTES];
    let n = file.read(&mut buf).ok()?;
    buf.truncate(n);
    let text = String::from_utf8_lossy(&buf);
    Some(text.lines().map(str::to_owned).collect())
}

/// Reads up to the last 32 KiB of a JSONL file as UTF-8 lines, skipping any partial leading line.
pub(super) fn read_tail_lines(path: &Path) -> Option<Vec<String>> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(TAIL_READ_BYTES as u64);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.lines();
    if start > 0 {
        lines.next();
    }
    Some(lines.map(str::to_owned).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Verifies Antigravity `.pbtxt` annotation parsing (including escapes) and transcript fallback.
    #[test]
    fn extracts_antigravity_transcript_title() {
        assert_eq!(
            antigravity::parse_pbtxt_title("title:\"TokenTrackerDev\"").as_deref(),
            Some("TokenTrackerDev")
        );
        assert_eq!(
            antigravity::parse_pbtxt_title("pinned: true title: \"Fix \\\"quote\\\" \\\\ path\"")
                .as_deref(),
            Some("Fix \"quote\" \\ path")
        );
        assert_eq!(antigravity::parse_pbtxt_title("archived: true"), None);

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("transcript.jsonl");
        fs::write(
            &path,
            "{\"type\":\"USER_INPUT\",\"content\":\"<USER_REQUEST>\\nFix the quota jump bug\\nMore details here\\n</USER_REQUEST>\"}\n",
        )
        .expect("write");
        assert_eq!(
            antigravity::extract_from_transcript(&path).as_deref(),
            Some("Fix the quota jump bug")
        );
    }

    /// Verifies Codex prefers `session_index.jsonl` renames and falls back to the first rollout prompt.
    #[test]
    fn extracts_codex_index_and_rollout_titles() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(
            dir.path().join("session_index.jsonl"),
            concat!(
                "{\"id\":\"019d2ab7-1825-7f70-81a7-2142ca4de4a7\",\"thread_name\":\"Old Title\"}\n",
                "{\"id\":\"019d2ab7-1825-7f70-81a7-2142ca4de4a7\",\"thread_name\":\"Renamed Codex Thread\"}\n"
            ),
        )
        .expect("write index");
        let index = codex::load_session_index(dir.path());
        assert_eq!(
            codex::lookup_index_title(
                "rollout-2026-11-04T21-55-15-019d2ab7-1825-7f70-81a7-2142ca4de4a7",
                &index
            ),
            Some("Renamed Codex Thread")
        );

        let rollout = dir.path().join("rollout-2026-11-04T21-55-15-other.jsonl");
        fs::write(
            &rollout,
            concat!(
                "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":\"<environment_context>linux</environment_context>\"}}\n",
                "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"Build the dark mode toggle\"}}\n"
            ),
        )
        .expect("write rollout");
        assert_eq!(
            codex::extract_from_rollout(&rollout).as_deref(),
            Some("Build the dark mode toggle")
        );
    }

    /// Verifies Claude Code prefers tail `custom-title`, then `summary`, then first non-command user prompt.
    #[test]
    fn extracts_claude_custom_summary_and_prompt_titles() {
        let dir = tempfile::tempdir().expect("tempdir");

        let renamed = dir.path().join("renamed.jsonl");
        fs::write(
            &renamed,
            concat!(
                "{\"type\":\"user\",\"message\":{\"content\":\"Initial prompt\"}}\n",
                "{\"type\":\"summary\",\"summary\":\"Auto Summary\"}\n",
                "{\"type\":\"custom-title\",\"customTitle\":\"Custom Renamed Chat\"}\n"
            ),
        )
        .expect("write renamed");
        assert_eq!(
            claude::extract_from_session(&renamed).as_deref(),
            Some("Custom Renamed Chat")
        );

        let summarized = dir.path().join("summary.jsonl");
        fs::write(
            &summarized,
            concat!(
                "{\"type\":\"user\",\"message\":{\"content\":\"Initial prompt\"}}\n",
                "{\"type\":\"summary\",\"summary\":\"Auto Summary\"}\n"
            ),
        )
        .expect("write summary");
        assert_eq!(
            claude::extract_from_session(&summarized).as_deref(),
            Some("Auto Summary")
        );

        let prompt_only = dir.path().join("prompt.jsonl");
        fs::write(
            &prompt_only,
            concat!(
                "{\"type\":\"user\",\"message\":{\"content\":\"<command-name>/clear</command-name>\"}}\n",
                "{\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Investigate memory spike\"}]}}\n"
            ),
        )
        .expect("write prompt");
        assert_eq!(
            claude::extract_from_session(&prompt_only).as_deref(),
            Some("Investigate memory spike")
        );
    }
}
