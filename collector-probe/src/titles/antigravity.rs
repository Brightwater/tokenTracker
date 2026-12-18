use super::{normalize_title, read_head_lines};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
struct TranscriptEntry {
    #[serde(rename = "type")]
    kind: Option<String>,
    content: Option<String>,
}

/// Loads conversation titles from Antigravity `annotations/<session_id>.pbtxt` files for all wanted session IDs.
pub fn load_annotation_titles(
    annotation_dirs: &[PathBuf],
    wanted: &HashSet<&str>,
) -> HashMap<String, String> {
    let mut titles = HashMap::new();
    for dir in annotation_dirs {
        if !dir.is_dir() {
            continue;
        }
        for &sid in wanted {
            if titles.contains_key(sid) {
                continue;
            }
            let path = dir.join(format!("{sid}.pbtxt"));
            if let Some(title) = read_annotation_title(&path) {
                titles.insert(sid.to_owned(), title);
            }
        }
    }
    titles
}

/// Reads and parses `title:"..."` from one Antigravity `.pbtxt` annotation file.
pub fn read_annotation_title(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    parse_pbtxt_title(&raw).and_then(|s| normalize_title(&s))
}

/// Extracts and unescapes the `title:"..."` string field from a protobuf text-format annotation.
pub(super) fn parse_pbtxt_title(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Match field name `title` at start of file or after whitespace/delimiter.
        let at_boundary = i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_';
        if at_boundary && raw[i..].starts_with("title") {
            let mut j = i + "title".len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b':' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    return parse_pbtxt_quoted(&raw[j + 1..]);
                }
            }
        }
        i += 1;
    }
    None
}

/// Unescapes a protobuf text-format double-quoted string starting immediately after the opening `"`.
fn parse_pbtxt_quoted(rest: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

/// Extracts a fallback title from the first `USER_INPUT` entry in an Antigravity `transcript.jsonl` file.
pub fn extract_from_transcript(path: &Path) -> Option<String> {
    let lines = read_head_lines(path)?;
    for line in lines {
        let Ok(entry) = serde_json::from_str::<TranscriptEntry>(&line) else {
            continue;
        };
        if entry.kind.as_deref() != Some("USER_INPUT") {
            continue;
        }
        let Some(content) = entry.content.as_deref() else {
            continue;
        };
        let stripped = strip_user_request_tags(content);
        if let Some(title) = normalize_title(stripped) {
            return Some(title);
        }
    }
    None
}

/// Extracts the inner text of `<USER_REQUEST>...</USER_REQUEST>` when present.
fn strip_user_request_tags(raw: &str) -> &str {
    let after_open = raw
        .split_once("<USER_REQUEST>")
        .map(|(_, rest)| rest)
        .unwrap_or(raw);
    after_open
        .split_once("</USER_REQUEST>")
        .map(|(inner, _)| inner)
        .unwrap_or(after_open)
}
