pub mod connection;
pub mod preferences;

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// Resolves a file inside the desktop user's `token-tracker` platform configuration directory.
pub(crate) fn config_file_path(filename: &str) -> Result<PathBuf, String> {
    dirs::config_dir()
        .map(|p| p.join("token-tracker").join(filename))
        .ok_or_else(|| "User configuration directory unavailable".into())
}

/// Atomically writes UTF-8 text to `path` via a sibling temporary file, creating parent directories when needed.
pub(crate) fn write_atomic_text(path: &Path, content: &str) -> Result<(), String> {
    let dir = path.parent().ok_or("Invalid configuration path")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    file.write_all(content.as_bytes())
        .map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}
