use crate::{Result, activity, tokscale, watcher};
use chrono::Utc;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use token_tracker_protocol::{ChatTotal, Event, ModelUsage, Resume, Tokens};
use tokio::runtime::Runtime;
use tokscale_core::{BucketTimezone, GroupBy, scanner::ScannerSettings};

/// Latest modification timestamp and best transcript file found for one session.
struct SessionFileInfo {
    mtime_ms: i64,
    transcript_path: Option<(i64, PathBuf)>,
}

/// Runs one isolated scan in a short-lived child process, reading `Resume` from stdin and writing NDJSON `Event`s to stdout.
pub fn run_scan_worker(include_completed_days: bool) -> Result<()> {
    let remote: Resume = serde_json::from_reader(io::stdin().lock())?;
    let runtime = tokscale::current_thread_runtime()?;
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    scan(&runtime, &remote, include_completed_days, &mut |event| {
        serde_json::to_writer(&mut out, &event)?;
        writeln!(out)?;
        Ok(())
    })?;
    out.flush()?;
    Ok(())
}

/// Emits changed chat totals and, when requested, missing completed days from Tokscale reports.
pub fn scan(
    runtime: &Runtime,
    remote: &Resume,
    include_completed_days: bool,
    emit: &mut impl FnMut(Event) -> Result<()>,
) -> Result<()> {
    let now = Utc::now().timestamp_millis();
    let scanner_settings = tokscale::load_scanner_settings()?;

    {
        let chat_options =
            tokscale::report_options(GroupBy::ClientSession, scanner_settings.clone());
        let chats = runtime.block_on(tokscale_core::get_model_report_v2(chat_options))?;
        let wanted_sessions: HashSet<&str> = chats
            .report
            .entries
            .iter()
            .filter_map(|row| row.session_id.as_deref())
            .collect();
        let session_files = collect_session_files(&scanner_settings, &wanted_sessions);
        let mut activity_cache: HashMap<(String, String), Option<String>> = HashMap::new();

        for row in chats.report.entries {
            let file_info = row
                .session_id
                .as_deref()
                .and_then(|id| session_files.get(id));
            let source_at_ms = file_info.map(|info| info.mtime_ms);
            let live_activity = detect_recent_activity(
                now,
                &row.client,
                row.session_id.as_deref(),
                file_info,
                &mut activity_cache,
            );
            let usage = ModelUsage {
                client: row.client,
                model: row.model,
                provider: non_empty(row.provider),
                tokens: Tokens {
                    input: row.input,
                    output: row.output,
                    cache_read: row.cache_read,
                    cache_write: row.cache_write,
                    reasoning: row.reasoning,
                },
                message_count: i64::from(row.message_count),
                estimated_cost_usd: None,
            };
            let total = ChatTotal {
                client: usage.client.clone(),
                session_id: row.session_id.clone(),
                model: usage.model.clone(),
                provider: usage.provider.clone(),
                tokens: usage.tokens,
                message_count: usage.message_count,
                source_at_ms,
                activity: live_activity.clone(),
            };
            if !remote.chats.contains(&total) {
                emit(Event::Chat {
                    observed_at_ms: now,
                    source_at_ms,
                    activity: live_activity,
                    session_id: row.session_id,
                    account: None,
                    usage,
                })?;
            }
        }
    }

    if !include_completed_days {
        return Ok(());
    }

    let today = BucketTimezone::from_scanner_settings(&scanner_settings)
        .today()
        .to_string();
    let daily_options = tokscale::report_options(GroupBy::default(), scanner_settings);
    let graph = runtime.block_on(tokscale_core::generate_local_graph_report_v2(daily_options))?;

    for day in graph.contributions {
        if day.date >= today || day.clients.is_empty() || remote.completed_days.contains(&day.date)
        {
            continue;
        }
        let rows = day
            .clients
            .into_iter()
            .map(|row| ModelUsage {
                client: row.client,
                model: row.model_id,
                provider: non_empty(row.provider_id),
                tokens: Tokens {
                    input: row.tokens.input,
                    output: row.tokens.output,
                    cache_read: row.tokens.cache_read,
                    cache_write: row.tokens.cache_write,
                    reasoning: row.tokens.reasoning,
                },
                message_count: i64::from(row.messages),
                estimated_cost_usd: None,
            })
            .collect();
        emit(Event::Day {
            observed_at_ms: now,
            date: day.date,
            cost_is_complete: None,
            rows,
        })?;
    }
    Ok(())
}

/// Drops empty provider strings so missing providers stay consistently `None`.
fn non_empty(value: String) -> Option<String> {
    if value.is_empty() { None } else { Some(value) }
}

/// Tails a session's transcript only when its mtime is within the live activity window, caching per session.
fn detect_recent_activity(
    now_ms: i64,
    client: &str,
    session_id: Option<&str>,
    file_info: Option<&SessionFileInfo>,
    cache: &mut HashMap<(String, String), Option<String>>,
) -> Option<String> {
    let session_id = session_id?;
    let info = file_info?;
    if now_ms - info.mtime_ms > activity::ACTIVE_TAIL_WINDOW_MS {
        return None;
    }
    let (_, path) = info.transcript_path.as_ref()?;
    let key = (client.to_owned(), session_id.to_owned());
    cache
        .entry(key)
        .or_insert_with(|| activity::detect(client, path))
        .clone()
}

/// Scans configured client directories to find each session's latest mtime and transcript file path.
fn collect_session_files(
    settings: &ScannerSettings,
    wanted: &HashSet<&str>,
) -> HashMap<String, SessionFileInfo> {
    let mut found = HashMap::new();
    if wanted.is_empty() {
        return found;
    }
    let Ok(sources) = watcher::sources(settings) else {
        return found;
    };
    for root in sources.roots() {
        if root.is_dir() {
            walk_session_files(root, wanted, None, 0, &mut found);
        }
    }
    found
}

/// Recursively collects whole-second file mtimes and transcript paths matching session stems or directories.
fn walk_session_files(
    dir: &Path,
    wanted: &HashSet<&str>,
    enclosing_session: Option<&str>,
    depth: usize,
    found: &mut HashMap<String, SessionFileInfo>,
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
            let dir_name = entry.file_name();
            let dir_str = dir_name.to_str();
            let next_session = dir_str
                .filter(|name| wanted.contains(*name))
                .or(enclosing_session);
            if let Some(session) = next_session
                && let Some(mtime_ms) = file_mtime_ms(&path)
            {
                record_session_file(found, session, mtime_ms, None);
            }
            walk_session_files(&path, wanted, next_session, depth + 1, found);
        } else if file_type.is_file() {
            if is_ignored_sidecar(&path) {
                continue;
            }
            let matched = enclosing_session.or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|stem| wanted.contains(*stem))
            });
            if let Some(session) = matched
                && let Some(mtime_ms) = file_mtime_ms(&path)
            {
                let transcript = is_transcript_file(&path).then_some(path.as_path());
                record_session_file(found, session, mtime_ms, transcript);
            }
        }
    }
}

/// Returns true for lightweight JSON/JSONL transcript files eligible for live activity tailing.
fn is_transcript_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name == "transcript_full.jsonl" {
        return false;
    }
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("jsonl" | "json")
    )
}

/// Skips SQLite read sidecars and lock files whose mtime changes when scanning read-only.
fn is_ignored_sidecar(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name.ends_with("-shm")
        || name.ends_with("-wal")
        || name.ends_with("-journal")
        || name.ends_with(".lock")
}

/// Stores the latest observed whole-second mtime and newest transcript path for `session_id`.
fn record_session_file(
    found: &mut HashMap<String, SessionFileInfo>,
    session_id: &str,
    mtime_ms: i64,
    transcript: Option<&Path>,
) {
    let entry = found
        .entry(session_id.to_owned())
        .or_insert(SessionFileInfo {
            mtime_ms,
            transcript_path: None,
        });
    entry.mtime_ms = entry.mtime_ms.max(mtime_ms);
    if let Some(path) = transcript {
        let replace = match &entry.transcript_path {
            None => true,
            Some((prev_ms, _)) => mtime_ms >= *prev_ms,
        };
        if replace {
            entry.transcript_path = Some((mtime_ms, path.to_path_buf()));
        }
    }
}

/// Reads a path's modification time as UTC Unix milliseconds truncated to whole seconds.
fn file_mtime_ms(path: &Path) -> Option<i64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let secs = modified.duration_since(UNIX_EPOCH).ok()?.as_secs();
    i64::try_from(secs).ok().map(|s| s * 1_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_file_stem_and_directory_session_mtimes() {
        let root = tempfile::tempdir().expect("tempdir");
        let codex_dir = root.path().join("sessions/2026/11/04");
        fs::create_dir_all(&codex_dir).expect("create codex dir");
        fs::write(
            codex_dir.join("rollout-2026-11-04T21-55-15-abc.jsonl"),
            "{}",
        )
        .expect("write codex file");

        let agy_dir = root
            .path()
            .join("brain/session-uuid-123/.system_generated/logs");
        fs::create_dir_all(&agy_dir).expect("create agy dir");
        fs::write(agy_dir.join("transcript.jsonl"), "{}").expect("write agy log");

        let sidecar_dir = root.path().join("conversations");
        fs::create_dir_all(&sidecar_dir).expect("create conversations dir");
        fs::write(sidecar_dir.join("only-sidecar-id.db-shm"), "").expect("write shm");
        fs::write(sidecar_dir.join("only-sidecar-id.db-wal"), "").expect("write wal");
        fs::write(sidecar_dir.join("only-sidecar-id.lock"), "").expect("write lock");

        let wanted: HashSet<&str> = [
            "rollout-2026-11-04T21-55-15-abc",
            "session-uuid-123",
            "only-sidecar-id",
        ]
        .into_iter()
        .collect();
        let mut found = HashMap::new();
        walk_session_files(root.path(), &wanted, None, 0, &mut found);

        assert!(
            found
                .get("rollout-2026-11-04T21-55-15-abc")
                .is_some_and(|info| info.mtime_ms > 0
                    && info.mtime_ms % 1_000 == 0
                    && info.transcript_path.is_some())
        );
        assert!(found.get("session-uuid-123").is_some_and(|info| {
            info.mtime_ms > 0
                && info.mtime_ms % 1_000 == 0
                && info
                    .transcript_path
                    .as_ref()
                    .is_some_and(|(_, p)| p.ends_with("transcript.jsonl"))
        }));
        assert!(!found.contains_key("only-sidecar-id"));
    }
}
