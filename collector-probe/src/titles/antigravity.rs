use super::{normalize_title, read_head_lines};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

const MAX_LS_PAGES: usize = 10;

#[derive(Deserialize, Serialize)]
struct CachedLsSession {
    address: String,
    csrf_token: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListConversationsRequest<'a> {
    page_size: u32,
    include_archived: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    page_token: Option<&'a str>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListConversationsResponse {
    #[serde(default)]
    conversations: Vec<LsConversation>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct LsConversation {
    id: String,
    annotations: Option<LsAnnotations>,
    state: Option<LsState>,
}

#[derive(Deserialize)]
struct LsAnnotations {
    title: Option<String>,
}

#[derive(Deserialize)]
struct LsState {
    summary: Option<String>,
}

#[derive(Deserialize)]
struct TranscriptEntry {
    #[serde(rename = "type")]
    kind: Option<String>,
    content: Option<String>,
}

/// Persists `ANTIGRAVITY_LS_ADDRESS` and `ANTIGRAVITY_CSRF_TOKEN` from the current `agy` hook environment for background scans.
pub fn cache_ls_session_from_env() {
    let Some((address, csrf_token)) = read_env_vars() else {
        return;
    };
    let Some(path) = agy_ls_cache_path() else {
        return;
    };
    let Some(dir) = path.parent() else {
        return;
    };
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let Ok(mut temp) = tempfile::NamedTempFile::new_in(dir) else {
        return;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = temp
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600));
    }
    let cached = CachedLsSession {
        address,
        csrf_token,
    };
    if serde_json::to_writer(&mut temp, &cached).is_ok() && writeln!(temp).is_ok() {
        let _ = temp.persist(&path);
    }
}

/// Fetches custom and auto-generated conversation titles from the local Antigravity Language Server when running.
pub fn fetch_ls_titles(home: &Path) -> HashMap<String, String> {
    let Ok(client) = Client::builder()
        .timeout(Duration::from_millis(1500))
        .build()
    else {
        return HashMap::new();
    };

    let mut candidates = Vec::new();
    if let Some(pair) = read_env_vars() {
        candidates.push(pair);
    }
    if let Some(path) = agy_ls_cache_path()
        && let Some(pair) = read_cached_ls_session(&path)
        && !candidates.contains(&pair)
    {
        candidates.push(pair);
    }
    let env_path = home.join(".gemini/antigravity-cli/active_session.env");
    if let Some(pair) = read_session_env(&env_path)
        && !candidates.contains(&pair)
    {
        candidates.push(pair);
    }

    for (address, csrf) in candidates {
        if let Some(titles) = fetch_titles_from_ls(&client, &address, &csrf) {
            return titles;
        }
    }
    HashMap::new()
}

/// Calls `ListConversations` against one Antigravity Language Server endpoint, returning `None` if unreachable.
fn fetch_titles_from_ls(
    client: &Client,
    address: &str,
    csrf: &str,
) -> Option<HashMap<String, String>> {
    let base = address.trim_start_matches("http://");
    let url = format!("http://{base}/product.v1.ConversationService/ListConversations");
    let mut titles = HashMap::new();
    let mut page_token: Option<String> = None;

    for page in 0..MAX_LS_PAGES {
        let body = ListConversationsRequest {
            page_size: 100,
            include_archived: true,
            page_token: page_token.as_deref(),
        };
        let resp = match client
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Connect-Protocol-Version", "1")
            .header("x-antigravity-csrf-token", csrf)
            .json(&body)
            .send()
        {
            Ok(resp) if resp.status().is_success() => resp,
            _ if page == 0 => return None,
            _ => break,
        };
        let Ok(parsed) = resp.json::<ListConversationsResponse>() else {
            if page == 0 {
                return None;
            }
            break;
        };
        for conv in parsed.conversations {
            let raw = conv
                .annotations
                .and_then(|a| a.title)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| conv.state.and_then(|s| s.summary));
            if let Some(title) = raw.as_deref().and_then(normalize_title) {
                titles.insert(conv.id, title);
            }
        }
        match parsed.next_page_token.filter(|t| !t.is_empty()) {
            Some(next) => page_token = Some(next),
            None => break,
        }
    }

    Some(titles)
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

/// Reads `ANTIGRAVITY_LS_ADDRESS` and `ANTIGRAVITY_CSRF_TOKEN` from the current process environment.
fn read_env_vars() -> Option<(String, String)> {
    let address = env::var("ANTIGRAVITY_LS_ADDRESS").ok()?;
    let csrf = env::var("ANTIGRAVITY_CSRF_TOKEN").ok()?;
    let address = address.trim();
    let csrf = csrf.trim();
    if address.is_empty() || csrf.is_empty() {
        return None;
    }
    Some((address.to_owned(), csrf.to_owned()))
}

/// Locates the cached Antigravity LS connection file next to `agy-quota.json`.
fn agy_ls_cache_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("token-tracker").join("agy-ls.json"))
}

/// Loads a cached `(address, csrf_token)` pair written by `collector-probe agy-statusline`.
fn read_cached_ls_session(path: &Path) -> Option<(String, String)> {
    let raw = fs::read_to_string(path).ok()?;
    let cached: CachedLsSession = serde_json::from_str(&raw).ok()?;
    if cached.address.is_empty() || cached.csrf_token.is_empty() {
        return None;
    }
    Some((cached.address, cached.csrf_token))
}

/// Parses `ANTIGRAVITY_LS_ADDRESS` and `ANTIGRAVITY_CSRF_TOKEN` from `active_session.env`.
fn read_session_env(path: &Path) -> Option<(String, String)> {
    let raw = fs::read_to_string(path).ok()?;
    let mut address = None;
    let mut csrf = None;
    for line in raw.lines() {
        let trimmed = line.trim().strip_prefix("export ").unwrap_or(line.trim());
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let val = value.trim().trim_matches('"').trim_matches('\'');
        if val.is_empty() {
            continue;
        }
        match key.trim() {
            "ANTIGRAVITY_LS_ADDRESS" => address = Some(val.to_owned()),
            "ANTIGRAVITY_CSRF_TOKEN" => csrf = Some(val.to_owned()),
            _ => {}
        }
    }
    Some((address?, csrf?))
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
