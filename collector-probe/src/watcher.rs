use crate::Result;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
    },
};
use tokscale_core::{
    ClientId,
    scanner::{ScannerSettings, built_in_extra_scan_paths_for, extra_scan_paths_for},
};
use tracing::warn;

pub struct Sources {
    roots: Vec<PathBuf>,
    client_roots: Vec<(String, PathBuf)>,
    opencode: PathBuf,
}

impl Sources {
    /// Returns the absolute client scan root directories discovered for this host.
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// Returns `(client_name, root_dir)` pairs used to scan active session transcripts.
    pub fn client_roots(&self) -> &[(String, PathBuf)] {
        &self.client_roots
    }
}

/// Resolves source directories using the same home and client settings as the report scanner.
pub fn sources(settings: &ScannerSettings) -> Result<Sources> {
    let home = tokscale_core::paths::home_dir().ok_or("cannot locate home directory")?;
    let home = home.to_str().ok_or("home path is not UTF-8")?;
    let enabled: HashSet<_> = ClientId::iter().collect();
    let mut client_roots: Vec<(String, PathBuf)> = enabled
        .iter()
        .map(|id| (id.as_str().to_owned(), id.data().resolve_path(home).into()))
        .collect();
    client_roots.extend(
        built_in_extra_scan_paths_for(home, &enabled, true)
            .into_iter()
            .map(|(id, p)| (id.as_str().to_owned(), p)),
    );
    client_roots.extend(
        extra_scan_paths_for(settings, &enabled)
            .into_iter()
            .map(|(id, p)| (id.as_str().to_owned(), p)),
    );
    client_roots.extend(
        settings
            .opencode_db_paths
            .iter()
            .cloned()
            .map(|p| (ClientId::OpenCode.as_str().to_owned(), p)),
    );
    // Antigravity stores conversation DBs in `.../conversations` and live transcripts in sibling `.../brain`.
    let antigravity_brains: Vec<(String, PathBuf)> = client_roots
        .iter()
        .filter(|(client, root)| {
            client.starts_with("antigravity")
                && root.file_name().and_then(|n| n.to_str()) == Some("conversations")
        })
        .filter_map(|(client, root)| Some((client.clone(), root.parent()?.join("brain"))))
        .collect();
    client_roots.extend(antigravity_brains);
    client_roots.retain(|(_, root)| root.is_absolute());
    let roots: Vec<PathBuf> = client_roots.iter().map(|(_, p)| p.clone()).collect();
    let opencode = PathBuf::from(ClientId::OpenCode.data().root.resolve(home)).join("opencode");
    Ok(Sources {
        roots,
        client_roots,
        opencode,
    })
}

/// Watches installed sources recursively and missing roots via their nearest existing parent.
pub fn subscribe(
    sources: &Sources,
    wake: SyncSender<()>,
    refresh: Arc<AtomicBool>,
) -> Result<RecommendedWatcher> {
    let roots = sources.roots.clone();
    let opencode = sources.opencode.clone();
    let mut watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
        let changed = match result {
            Ok(event) => {
                if event.need_rescan()
                    || (!matches!(event.kind, EventKind::Access(_))
                        && event.paths.iter().any(|path| {
                            opencode.starts_with(path)
                                || roots.iter().any(|root| root.starts_with(path))
                        }))
                {
                    refresh.store(true, Ordering::Relaxed);
                    true
                } else {
                    relevant(&event, &roots, &opencode)
                }
            }
            Err(error) => {
                refresh.store(true, Ordering::Relaxed);
                warn!(error = %error, "filesystem notification failed, scheduling watcher refresh");
                true
            }
        };
        if changed {
            let _ = wake.try_send(());
        }
    })?;
    let mut watches = HashMap::new();
    for root in sources.roots.iter().chain([&sources.opencode]) {
        if root.is_dir() && root != &sources.opencode {
            watches.insert(root.as_path(), RecursiveMode::Recursive);
        }
        if let Some(existing) = root
            .parent()
            .and_then(|p| p.ancestors().find(|p| p.is_dir()))
        {
            watches
                .entry(existing)
                .or_insert(RecursiveMode::NonRecursive);
        }
    }
    if sources.opencode.is_dir() {
        watches
            .entry(&sources.opencode)
            .or_insert(RecursiveMode::NonRecursive);
    }
    for (path, mode) in watches {
        watcher
            .watch(path, mode)
            .map_err(|err| format!("watch {}: {err}", path.display()))?;
    }
    Ok(watcher)
}

/// Recognizes writes, replacements, and new source directories while ignoring reads and SQLite reader sidecars.
fn relevant(event: &Event, roots: &[PathBuf], opencode: &Path) -> bool {
    use notify::event::ModifyKind;
    if !matches!(
        event.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any)
    ) {
        return false;
    }
    event.paths.iter().any(|path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.ends_with("-shm") {
            return false;
        }
        let source = if let Some(base) = name.strip_suffix("-wal") {
            if !matches!(event.kind, EventKind::Modify(_)) {
                return false;
            }
            path.with_file_name(base)
        } else {
            path.clone()
        };
        opencode.starts_with(&source)
            || (source.parent() == Some(opencode)
                && name.starts_with("opencode")
                && source.extension().is_some_and(|ext| ext == "db"))
            || roots
                .iter()
                .any(|root| source.starts_with(root) || root.starts_with(&source))
    })
}
