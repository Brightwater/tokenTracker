use crate::AppWindow;
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};
use token_tracker_collector::{
    service,
    setup::{self, AgyStatuslineState, ServiceState, ServiceTarget},
};

const LOCAL_AGGREGATOR_ADDR: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8787);

/// Manages optional in-process collector and local aggregator threads and syncs setup state to Settings.
pub struct LocalCollectorController {
    collector_stop: Option<Arc<AtomicBool>>,
    collector_handle: Option<JoinHandle<()>>,
    collector_running_in_app: Arc<AtomicBool>,
    aggregator_stop: Option<Arc<AtomicBool>>,
    aggregator_handle: Option<JoinHandle<()>>,
    aggregator_running_in_app: Arc<AtomicBool>,
}

/// Returns the default SQLite path used by the bundled local aggregator.
pub fn local_aggregator_db_path() -> Result<PathBuf, String> {
    let base = dirs::data_local_dir()
        .or_else(dirs::config_dir)
        .ok_or_else(|| "user local data directory is unavailable".to_owned())?;
    let dir = base.join("token-tracker");
    fs::create_dir_all(&dir).map_err(|err| format!("failed to create {}: {err}", dir.display()))?;
    Ok(dir.join("usage.sqlite3"))
}

/// Returns the exclusive lockfile path for the bundled local aggregator.
fn aggregator_lock_path() -> Result<PathBuf, String> {
    let dir = dirs::config_dir()
        .ok_or_else(|| "user configuration directory is unavailable".to_owned())?
        .join("token-tracker");
    fs::create_dir_all(&dir).map_err(|err| format!("failed to create {}: {err}", dir.display()))?;
    Ok(dir.join("aggregator.lock"))
}

/// Attempts to acquire the exclusive OS lock for the bundled local aggregator without blocking.
fn try_acquire_aggregator_lock() -> Result<Option<File>, String> {
    let path = aggregator_lock_path()?;
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|err| format!("failed to open {}: {err}", path.display()))?;
    match file.try_lock() {
        Ok(()) => {
            let _ = file.set_len(0);
            let _ = writeln!(file, "{}", std::process::id());
            Ok(Some(file))
        }
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(err)) => Err(format!("lock error: {err}")),
    }
}

/// Returns `true` when another process currently holds the local aggregator lock.
fn is_aggregator_lock_held() -> bool {
    matches!(try_acquire_aggregator_lock(), Ok(None))
}

/// Runs the bundled local aggregator in the foreground (used by `tokenTracker-app aggregator` OS service).
pub fn run_local_aggregator_foreground() -> Result<(), Box<dyn std::error::Error>> {
    let _lock = match try_acquire_aggregator_lock()? {
        Some(file) => file,
        None => {
            return Err(
                "another local aggregator instance is already running on this machine".into(),
            );
        }
    };
    let db_path = local_aggregator_db_path()?;
    token_tracker_aggregator::run_embedded(
        LOCAL_AGGREGATOR_ADDR,
        &db_path,
        Arc::new(AtomicBool::new(false)),
    )
}

impl LocalCollectorController {
    /// Creates an idle controller with neither in-app collector nor aggregator running.
    pub fn new() -> Self {
        Self {
            collector_stop: None,
            collector_handle: None,
            collector_running_in_app: Arc::new(AtomicBool::new(false)),
            aggregator_stop: None,
            aggregator_handle: None,
            aggregator_running_in_app: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Starts the in-app collector thread unless already running or an external collector holds the lock.
    pub fn start_collector(&mut self) -> Result<&'static str, String> {
        if self.collector_running_in_app.load(Ordering::Relaxed) {
            return Ok("Built-in collector is already running.");
        }
        if service::is_collector_running() {
            return Ok("An external collector service is already running on this machine.");
        }
        self.stop_collector();

        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let running_flag = self.collector_running_in_app.clone();
        running_flag.store(true, Ordering::Relaxed);
        let handle = thread::spawn(move || {
            let _ = service::run_until(true, thread_stop);
            running_flag.store(false, Ordering::Relaxed);
        });
        self.collector_stop = Some(stop);
        self.collector_handle = Some(handle);
        Ok("Started built-in collector while Token Tracker is open.")
    }

    /// Signals the in-app collector thread to stop and waits for it to release its lock.
    pub fn stop_collector(&mut self) {
        if let Some(stop) = self.collector_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = self.collector_handle.take() {
            let _ = handle.join();
        }
        self.collector_running_in_app
            .store(false, Ordering::Relaxed);
    }

    /// Starts the in-app local aggregator on `127.0.0.1:8787` without altering saved remote endpoints.
    pub fn start_aggregator(&mut self, active_source: &str) -> Result<String, String> {
        if self.aggregator_running_in_app.load(Ordering::Relaxed) {
            return Ok(
                "Built-in local aggregator is already running on http://127.0.0.1:8787.".to_owned(),
            );
        }
        if is_aggregator_lock_held() {
            return Ok(
                "A local aggregator background service is already running on this machine."
                    .to_owned(),
            );
        }
        self.stop_aggregator();

        let lock = match try_acquire_aggregator_lock()? {
            Some(file) => file,
            None => {
                return Ok(
                    "A local aggregator background service is already running on this machine."
                        .to_owned(),
                );
            }
        };
        let db_path = local_aggregator_db_path()?;

        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let running_flag = self.aggregator_running_in_app.clone();
        running_flag.store(true, Ordering::Relaxed);
        let handle = thread::spawn(move || {
            let _held_lock = lock;
            let _ = token_tracker_aggregator::run_embedded(
                LOCAL_AGGREGATOR_ADDR,
                &db_path,
                thread_stop,
            );
            running_flag.store(false, Ordering::Relaxed);
        });
        self.aggregator_stop = Some(stop);
        self.aggregator_handle = Some(handle);

        if active_source == "http://127.0.0.1:8787" {
            Ok("Started local aggregator on http://127.0.0.1:8787.".to_owned())
        } else {
            Ok("Started local aggregator on http://127.0.0.1:8787. Your saved remote endpoint was not changed; set Aggregator Server above to 127.0.0.1:8787 if you want to view it.".to_owned())
        }
    }

    /// Signals the in-app local aggregator thread to stop and waits for SQLite pool shutdown.
    pub fn stop_aggregator(&mut self) {
        if let Some(stop) = self.aggregator_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = self.aggregator_handle.take() {
            let _ = handle.join();
        }
        self.aggregator_running_in_app
            .store(false, Ordering::Relaxed);
    }

    /// Reads local collector, local aggregator, and Antigravity statusline state and updates Settings.
    pub fn sync_to_window(&self, window: &AppWindow, collector_pref: bool, aggregator_pref: bool) {
        let status = setup::inspect_status();
        let in_app_collector = self.collector_running_in_app.load(Ordering::Relaxed);
        let in_app_aggregator = self.aggregator_running_in_app.load(Ordering::Relaxed);
        let agg_service_state = setup::inspect_service_state_for(ServiceTarget::Aggregator);
        let agg_lock_active = is_aggregator_lock_held();
        let agg_service_plan =
            setup::describe_service_install_for(ServiceTarget::Aggregator, &status.exe_path);

        window.set_local_collector_enabled(collector_pref);
        window.set_local_aggregator_enabled(aggregator_pref);
        window.set_local_bundled_note(setup::BUNDLED_COLLECTOR_NOTE.into());

        let (collector_status, collector_ok) = if in_app_collector {
            ("Running in app", true)
        } else if status.service_state == ServiceState::Running || status.collector_lock_active {
            ("Handled by service", true)
        } else if collector_pref {
            ("Waiting", false)
        } else {
            ("Off", false)
        };
        window.set_local_collector_status(collector_status.into());
        window.set_local_collector_ok(collector_ok);

        window.set_local_service_status(status.service_state.label().into());
        window.set_local_service_ok(status.service_state == ServiceState::Running);
        window.set_local_service_installed(status.service_state.is_installed());
        window.set_local_service_supported(!matches!(
            status.service_state,
            ServiceState::Unsupported(_)
        ));
        window.set_local_service_plan(status.service_plan.into());

        let (agg_status, agg_ok) = if in_app_aggregator {
            ("Running in app", true)
        } else if agg_service_state == ServiceState::Running || agg_lock_active {
            ("Handled by service", true)
        } else if aggregator_pref {
            ("Waiting", false)
        } else {
            ("Off", false)
        };
        window.set_local_aggregator_status(agg_status.into());
        window.set_local_aggregator_ok(agg_ok);
        window.set_local_agg_service_status(agg_service_state.label().into());
        window.set_local_agg_service_ok(agg_service_state == ServiceState::Running);
        window.set_local_agg_service_installed(agg_service_state.is_installed());
        window.set_local_agg_service_plan(agg_service_plan.into());

        let (agy_status, agy_ok, agy_configured, agy_warning) = match &status.agy_statusline {
            AgyStatuslineState::NotConfigured => {
                ("Not configured".to_owned(), false, false, String::new())
            }
            AgyStatuslineState::ConfiguredByTokenTracker { .. } => {
                ("Configured".to_owned(), true, true, String::new())
            }
            AgyStatuslineState::ConfiguredByOther { command } => (
                "Custom hook set".to_owned(),
                false,
                false,
                format!("Warning: replaces your existing statusLine command (`{command}`)."),
            ),
        };
        window.set_local_agy_status(agy_status.into());
        window.set_local_agy_ok(agy_ok);
        window.set_local_agy_configured(agy_configured);
        window.set_local_agy_warning(agy_warning.into());
        window.set_local_agy_plan(status.agy_plan.into());
    }
}

impl Drop for LocalCollectorController {
    /// Ensures both in-app background threads receive stop signals when the app exits.
    fn drop(&mut self) {
        if let Some(stop) = self.collector_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(stop) = self.aggregator_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
    }
}
