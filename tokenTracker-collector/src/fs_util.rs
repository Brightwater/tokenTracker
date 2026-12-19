use crate::Result;
use std::{
    env,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

/// Reads a path's modification time as UTC Unix milliseconds truncated to whole seconds.
pub fn file_mtime_ms(path: &Path) -> Option<i64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let secs = modified.duration_since(UNIX_EPOCH).ok()?.as_secs();
    i64::try_from(secs).ok().map(|s| s * 1_000)
}

/// Returns true for SQLite read sidecars and lock files whose mtimes change during read-only scans.
pub fn is_ignored_sidecar(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name.ends_with("-shm")
        || name.ends_with("-wal")
        || name.ends_with("-journal")
        || name.ends_with(".lock")
}

/// Reads at most the final `max_bytes` of `path` as non-empty trimmed UTF-8 lines, skipping any partial leading line.
pub fn read_tail_lines(path: &Path, max_bytes: u64) -> Option<Vec<String>> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    let start = len.saturating_sub(max_bytes);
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

/// Resolves Codex CLI's home directory from `CODEX_HOME`, falling back to `~/.codex`.
pub fn codex_home_dir() -> Option<PathBuf> {
    if let Ok(dir) = env::var("CODEX_HOME")
        && !dir.trim().is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    dirs::home_dir().map(|home| home.join(".codex"))
}

/// Atomically writes `bytes` to `path` via a sibling temporary file, creating parent directories if needed.
pub fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .ok_or("invalid path without parent directory")?;
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}
