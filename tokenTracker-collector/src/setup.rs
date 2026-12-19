use crate::{Result, config, fs_util, service};
use serde_json::{Map, Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};

/// Which local component an OS user-level background service manages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceTarget {
    Collector,
    Aggregator,
}

impl ServiceTarget {
    /// Returns the systemd user unit filename on Linux.
    pub fn systemd_unit(self) -> &'static str {
        match self {
            Self::Collector => "token-tracker-collector.service",
            Self::Aggregator => "token-tracker-aggregator.service",
        }
    }

    /// Returns the Windows Task Scheduler task name.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn windows_task(self) -> &'static str {
        match self {
            Self::Collector => "TokenTrackerCollector",
            Self::Aggregator => "TokenTrackerAggregator",
        }
    }

    /// Returns the CLI subcommand passed to the executable by the service.
    pub fn subcommand(self) -> &'static str {
        match self {
            Self::Collector => "run",
            Self::Aggregator => "aggregator",
        }
    }

    /// Returns the human-readable description for unit files and status summaries.
    pub fn description(self) -> &'static str {
        match self {
            Self::Collector => "Token Tracker Local Collector",
            Self::Aggregator => "Token Tracker Local Aggregator",
        }
    }
}

/// Shared note reminding users that the desktop UI already bundles both the collector and local aggregator.
pub const BUNDLED_COLLECTOR_NOTE: &str = "tokenTracker-app includes both the local collector and an optional local aggregator (both toggleable in Settings; local aggregator is off by default so remote/Docker aggregator setups stay untouched). Use standalone tokenTracker-collector for headless VMs/servers.";

/// Current installation and runtime state of the OS background collector service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceState {
    NotInstalled,
    InstalledStopped,
    Running,
    Unsupported(&'static str),
}

impl ServiceState {
    /// Returns a short UI/CLI status label for this service state.
    pub fn label(&self) -> &'static str {
        match self {
            Self::NotInstalled => "Not installed",
            Self::InstalledStopped => "Installed (stopped)",
            Self::Running => "Running",
            Self::Unsupported(_) => "Unsupported OS",
        }
    }

    /// Returns `true` when the OS service definition is installed.
    pub fn is_installed(&self) -> bool {
        matches!(self, Self::InstalledStopped | Self::Running)
    }
}

/// Current state of the Antigravity CLI (`agy`) `statusLine` hook in `settings.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgyStatuslineState {
    NotConfigured,
    ConfiguredByTokenTracker { command: String },
    ConfiguredByOther { command: String },
}

/// Snapshot of local collector setup state and exact planned system changes.
#[derive(Debug, Clone)]
pub struct SetupStatus {
    pub exe_path: PathBuf,
    pub service_state: ServiceState,
    pub collector_lock_active: bool,
    pub agy_statusline: AgyStatuslineState,
    pub agy_settings_path: Option<PathBuf>,
    pub service_plan: String,
    pub agy_plan: String,
}

/// Outcome returned after installing or removing the OS background service.
#[derive(Debug, Clone)]
pub struct ServiceActionReport {
    pub summary: String,
    pub note: Option<String>,
}

/// Inspects the current executable, OS service state, collector lock, and `agy` statusline hook.
pub fn inspect_status() -> SetupStatus {
    let exe_path = resolve_current_exe();
    let service_state = inspect_service_state();
    let collector_lock_active = service::is_collector_running();
    let agy_settings_path = agy_settings_path();
    let agy_statusline = agy_settings_path
        .as_deref()
        .map(inspect_agy_statusline_at)
        .unwrap_or(AgyStatuslineState::NotConfigured);
    let service_plan = describe_service_install(&exe_path);
    let agy_plan = describe_agy_statusline(&exe_path, agy_settings_path.as_deref());

    SetupStatus {
        exe_path,
        service_state,
        collector_lock_active,
        agy_statusline,
        agy_settings_path,
        service_plan,
        agy_plan,
    }
}

/// Returns the best stable path to the currently running executable.
pub fn resolve_current_exe() -> PathBuf {
    #[cfg(target_os = "linux")]
    if let Ok(path) = fs::read_link("/proc/self/exe") {
        let s = path.to_string_lossy();
        if let Some(stripped) = s.strip_suffix(" (deleted)") {
            return PathBuf::from(stripped);
        }
        return path;
    }
    env::current_exe().unwrap_or_else(|_| PathBuf::from("tokenTracker-collector"))
}

/// Formats a shell-safe command string for `<exe> <subcommand>`, quoting paths with spaces.
pub fn format_command(exe: &Path, subcommand: &str) -> String {
    let raw = exe.to_string_lossy();
    if raw.contains(' ') || raw.contains('\t') {
        format!("\"{raw}\" {subcommand}")
    } else {
        format!("{raw} {subcommand}")
    }
}

/// Returns a plain-English explanation of every file and command `install_service_for` will touch.
pub fn describe_service_install_for(target: ServiceTarget, exe: &Path) -> String {
    #[cfg(target_os = "linux")]
    {
        let unit_name = target.systemd_unit();
        let unit_path = linux_unit_path(target)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| format!("~/.config/systemd/user/{unit_name}"));
        let exec = format_command(exe, target.subcommand());
        format!(
            "Creates user systemd unit {unit_path} running `{exec}`, runs `systemctl --user enable --now {unit_name}`, and runs `loginctl enable-linger` so it starts automatically at boot (even without logging in) and stays running after SSH logout."
        )
    }
    #[cfg(target_os = "windows")]
    {
        let task_name = target.windows_task();
        let exec = format_command(exe, target.subcommand());
        format!(
            "Adds per-user Windows startup entry `{task_name}` under HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run (no admin/UAC required) running `{exec}` on sign-in, and starts it immediately."
        )
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (target, exe);
        "Background service installation is currently supported on Linux (systemd user service) and Windows (Task Scheduler).".to_owned()
    }
}

/// Returns a plain-English explanation of every file and command `install_service` will touch for the collector.
pub fn describe_service_install(exe: &Path) -> String {
    describe_service_install_for(ServiceTarget::Collector, exe)
}

/// Returns a plain-English explanation of the exact `agy` `settings.json` edit.
pub fn describe_agy_statusline(exe: &Path, settings_path: Option<&Path>) -> String {
    let path_display = settings_path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "~/.gemini/antigravity-cli/settings.json".to_owned());
    let cmd = format_command(exe, "agy-statusline");
    format!(
        "Updates `statusLine` in {path_display} to run `{cmd}` (preserves all other keys; caches Antigravity quota snapshots locally for the collector)."
    )
}

/// Locates `~/.gemini/antigravity-cli/settings.json` for Antigravity CLI configuration.
pub fn agy_settings_path() -> Option<PathBuf> {
    dirs::home_dir().map(|home| {
        home.join(".gemini")
            .join("antigravity-cli")
            .join("settings.json")
    })
}

/// Inspects an Antigravity CLI `settings.json` file for an existing `statusLine` command.
pub fn inspect_agy_statusline_at(path: &Path) -> AgyStatuslineState {
    let Ok(content) = fs::read_to_string(path) else {
        return AgyStatuslineState::NotConfigured;
    };
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(&content) else {
        return AgyStatuslineState::NotConfigured;
    };
    let Some(command) = root
        .get("statusLine")
        .and_then(|v| v.get("command"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return AgyStatuslineState::NotConfigured;
    };
    if command.contains("agy-statusline") {
        AgyStatuslineState::ConfiguredByTokenTracker {
            command: command.to_owned(),
        }
    } else {
        AgyStatuslineState::ConfiguredByOther {
            command: command.to_owned(),
        }
    }
}

/// Writes the Token Tracker `statusLine` entry into `~/.gemini/antigravity-cli/settings.json`.
pub fn configure_agy_statusline(exe: &Path, overwrite_existing: bool) -> Result<PathBuf> {
    let path = agy_settings_path().ok_or("user home directory is unavailable")?;
    configure_agy_statusline_at(&path, exe, overwrite_existing)?;
    Ok(path)
}

/// Atomically updates `statusLine` inside the given `settings.json` while preserving other keys.
pub fn configure_agy_statusline_at(
    path: &Path,
    exe: &Path,
    overwrite_existing: bool,
) -> Result<()> {
    if !overwrite_existing
        && let AgyStatuslineState::ConfiguredByOther { command } = inspect_agy_statusline_at(path)
    {
        return Err(format!(
            "Antigravity statusLine is already configured to `{command}`; confirm overwrite to replace it"
        )
        .into());
    }

    let mut root = read_json_object(path)?;
    let cmd = format_command(exe, "agy-statusline");
    root.insert(
        "statusLine".to_owned(),
        json!({
            "type": "command",
            "command": cmd,
            "enabled": true,
        }),
    );

    let serialized = serde_json::to_string_pretty(&Value::Object(root))? + "\n";
    fs_util::write_atomic_bytes(path, serialized.as_bytes())?;
    Ok(())
}

/// Removes the Token Tracker `statusLine` entry from `~/.gemini/antigravity-cli/settings.json`.
pub fn remove_agy_statusline() -> Result<bool> {
    let path = agy_settings_path().ok_or("user home directory is unavailable")?;
    remove_agy_statusline_at(&path)
}

/// Atomically removes the `statusLine` key from the given `settings.json` when present.
pub fn remove_agy_statusline_at(path: &Path) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let mut root = read_json_object(path)?;
    if root.remove("statusLine").is_none() {
        return Ok(false);
    }
    let serialized = serde_json::to_string_pretty(&Value::Object(root))? + "\n";
    fs_util::write_atomic_bytes(path, serialized.as_bytes())?;
    Ok(true)
}

/// Reads an existing JSON object from `path`, or returns an empty map when the file does not exist.
fn read_json_object(path: &Path) -> Result<Map<String, Value>> {
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(err) => return Err(err.into()),
    };
    if content.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(&content)? {
        Value::Object(map) => Ok(map),
        _ => Err(format!("{} must contain a JSON object at top level", path.display()).into()),
    }
}

/// Builds the systemd user unit file content for Linux background service installation.
pub fn render_systemd_unit_for(target: ServiceTarget, exe: &Path) -> String {
    let exec = format_command(exe, target.subcommand());
    let desc = target.description();
    format!(
        "[Unit]\n\
         Description={desc}\n\
         After=network-online.target\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={exec}\n\
         Restart=always\n\
         RestartSec=5\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    )
}

/// Builds the collector systemd user unit file content for Linux background service installation.
pub fn render_systemd_unit(exe: &Path) -> String {
    render_systemd_unit_for(ServiceTarget::Collector, exe)
}

/// Locates the user's systemd unit file path on Linux for `target`.
#[cfg(target_os = "linux")]
fn linux_unit_path(target: ServiceTarget) -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("systemd").join("user").join(target.systemd_unit()))
}

/// Inspects whether the OS background collector service is installed and running.
pub fn inspect_service_state() -> ServiceState {
    inspect_service_state_for(ServiceTarget::Collector)
}

/// Inspects whether the OS background service for `target` is installed and running.
pub fn inspect_service_state_for(target: ServiceTarget) -> ServiceState {
    #[cfg(target_os = "linux")]
    {
        let Some(unit_path) = linux_unit_path(target) else {
            return ServiceState::NotInstalled;
        };
        if !unit_path.exists() {
            return ServiceState::NotInstalled;
        }
        let active = Command::new("systemctl")
            .args(["--user", "is-active", "--quiet", target.systemd_unit()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if active {
            ServiceState::Running
        } else {
            ServiceState::InstalledStopped
        }
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let Ok(output) = Command::new("reg")
            .args(["query", RUN_KEY, "/v", target.windows_task()])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        else {
            return ServiceState::NotInstalled;
        };
        if !output.status.success() {
            return ServiceState::NotInstalled;
        }
        let running = match target {
            ServiceTarget::Collector => service::is_collector_running(),
            ServiceTarget::Aggregator => is_named_lock_held("aggregator.lock"),
        };
        if running {
            ServiceState::Running
        } else {
            ServiceState::InstalledStopped
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = target;
        ServiceState::Unsupported("Background service setup is supported on Linux and Windows.")
    }
}

/// Installs and starts the OS user-level background collector service for `exe`.
pub fn install_service(exe: &Path) -> Result<ServiceActionReport> {
    install_service_for(ServiceTarget::Collector, exe)
}

/// Installs and starts the OS user-level background service for `target` running `exe`.
pub fn install_service_for(target: ServiceTarget, exe: &Path) -> Result<ServiceActionReport> {
    #[cfg(target_os = "linux")]
    {
        let unit_name = target.systemd_unit();
        let unit_path =
            linux_unit_path(target).ok_or("user configuration directory is unavailable")?;
        let unit = render_systemd_unit_for(target, exe);
        fs_util::write_atomic_bytes(&unit_path, unit.as_bytes())?;

        run_checked("systemctl", &["--user", "daemon-reload"])?;
        run_checked("systemctl", &["--user", "enable", "--now", unit_name])?;

        let user = env::var("USER").unwrap_or_default();
        let linger_note = if user.is_empty() {
            Some(
                "Run `sudo loginctl enable-linger <your-user>` to start at boot without logging in."
                    .to_owned(),
            )
        } else {
            let linger_ok = Command::new("loginctl")
                .args(["enable-linger", &user])
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if linger_ok {
                Some(format!(
                    "Enabled systemd linger for `{user}` (starts on boot without login and stays alive after SSH logout)."
                ))
            } else {
                Some(format!(
                    "Could not enable linger automatically. Run `sudo loginctl enable-linger {user}` so the service starts at boot without login and survives SSH logout."
                ))
            }
        };

        Ok(ServiceActionReport {
            summary: format!("Installed and started {unit_name}"),
            note: linger_note,
        })
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let entry_name = target.windows_task();
        let task_cmd = format_command(exe, target.subcommand());
        let create = Command::new("reg")
            .args([
                "add", RUN_KEY, "/v", entry_name, "/t", "REG_SZ", "/d", &task_cmd, "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        if !create.status.success() {
            let stderr = String::from_utf8_lossy(&create.stderr);
            return Err(format!("reg add failed: {}", stderr.trim()).into());
        }
        Command::new(exe)
            .arg(target.subcommand())
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .spawn()?;
        Ok(ServiceActionReport {
            summary: format!("Installed and started `{entry_name}`"),
            note: Some("Runs automatically on user sign-in without admin privileges.".to_owned()),
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (target, exe);
        Err("background service installation is currently supported on Linux and Windows".into())
    }
}

/// Stops and removes the OS user-level background collector service.
pub fn uninstall_service() -> Result<ServiceActionReport> {
    uninstall_service_for(ServiceTarget::Collector)
}

/// Stops and removes the OS user-level background service for `target`.
pub fn uninstall_service_for(target: ServiceTarget) -> Result<ServiceActionReport> {
    #[cfg(target_os = "linux")]
    {
        let unit_name = target.systemd_unit();
        let _ = Command::new("systemctl")
            .args(["--user", "disable", "--now", unit_name])
            .status();
        if let Some(unit_path) = linux_unit_path(target)
            && unit_path.exists()
        {
            fs::remove_file(&unit_path)?;
        }
        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status();
        Ok(ServiceActionReport {
            summary: format!("Removed {unit_name}"),
            note: None,
        })
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let entry_name = target.windows_task();
        let lock_file = match target {
            ServiceTarget::Collector => "collector.lock",
            ServiceTarget::Aggregator => "aggregator.lock",
        };
        if let Some(pid) = read_lock_pid(lock_file) {
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
        }
        let delete = Command::new("reg")
            .args(["delete", RUN_KEY, "/v", entry_name, "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        if !delete.status.success() {
            let stderr = String::from_utf8_lossy(&delete.stderr);
            return Err(format!("reg delete failed: {}", stderr.trim()).into());
        }
        Ok(ServiceActionReport {
            summary: format!("Removed startup entry `{entry_name}`"),
            note: None,
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = target;
        Err("background service removal is currently supported on Linux and Windows".into())
    }
}

/// Checks whether a named lockfile under `<config_dir>/token-tracker/` is currently locked by another process.
#[cfg(target_os = "windows")]
fn is_named_lock_held(filename: &str) -> bool {
    let Some(path) = dirs::config_dir().map(|dir| dir.join("token-tracker").join(filename)) else {
        return false;
    };
    let Ok(file) = fs::OpenOptions::new().read(true).write(true).open(&path) else {
        return false;
    };
    matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock))
}

/// Reads the recorded PID from a lockfile under `<config_dir>/token-tracker/` if present.
#[cfg(target_os = "windows")]
fn read_lock_pid(filename: &str) -> Option<u32> {
    let path = dirs::config_dir()?.join("token-tracker").join(filename);
    fs::read_to_string(path).ok()?.trim().parse::<u32>().ok()
}

/// Runs an external command and returns its stderr when it exits with a non-zero status.
#[cfg(target_os = "linux")]
fn run_checked(program: &str, args: &[&str]) -> Result<()> {
    let output = Command::new(program).args(args).output()?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(format!("{program} {} failed: {}", args.join(" "), stderr.trim()).into())
}

/// Runs the interactive `tokenTracker-collector setup` CLI wizard with explicit system-change prompts.
pub fn run_cli_setup() -> Result<()> {
    println!("Token Tracker Collector Setup");
    println!("-----------------------------");
    println!("Note: {BUNDLED_COLLECTOR_NOTE}");
    println!();

    let status = inspect_status();
    println!("Collector binary: {}", status.exe_path.display());

    // Step 1: Aggregator URL
    let resolved = config::load_aggregator_url()?;
    let config_file = resolved
        .config_path
        .as_deref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<config-dir>/token-tracker/server-url".to_owned());
    println!();
    println!("1) Aggregator URL");
    println!(
        "   Current: {} (source: {})",
        resolved.url,
        resolved.source.label()
    );
    println!("   Will write: {config_file}");
    let url_input = prompt_line("   Enter new URL or press Enter to keep current: ")?;
    if !url_input.is_empty() {
        let parsed = config::parse_address(&url_input)?;
        let saved = config::save_aggregator_url(&parsed)?;
        println!("   Saved {parsed} to {}", saved.display());
    } else {
        println!("   Kept {}", resolved.url);
    }

    // Step 2: Background Service
    println!();
    println!(
        "2) Background Service (current: {})",
        status.service_state.label()
    );
    println!("   What this will do: {}", status.service_plan);
    if !matches!(status.service_state, ServiceState::Unsupported(_)) {
        if prompt_yes_no("   Install and start the background service now? [y/N]: ")? {
            let report = install_service(&status.exe_path)?;
            println!("   {}", report.summary);
            if let Some(note) = report.note {
                println!("   Note: {note}");
            }
        } else {
            println!("   Skipped background service setup.");
        }
    }

    // Step 3: Antigravity CLI statusline
    println!();
    let agy_summary = match &status.agy_statusline {
        AgyStatuslineState::NotConfigured => "Not configured".to_owned(),
        AgyStatuslineState::ConfiguredByTokenTracker { command } => {
            format!("Already configured ({command})")
        }
        AgyStatuslineState::ConfiguredByOther { command } => {
            format!("Custom statusLine already set ({command})")
        }
    };
    println!("3) Antigravity CLI (`agy`) Quota Statusline (current: {agy_summary})");
    println!("   What this will do: {}", status.agy_plan);
    let prompt = match &status.agy_statusline {
        AgyStatuslineState::ConfiguredByOther { .. } => {
            "   WARNING: This will replace your existing custom statusLine. Overwrite? [y/N]: "
        }
        _ => "   Configure Antigravity CLI statusLine now? [y/N]: ",
    };
    if prompt_yes_no(prompt)? {
        let saved = configure_agy_statusline(&status.exe_path, true)?;
        println!("   Updated {}", saved.display());
    } else {
        println!("   Skipped Antigravity CLI statusLine setup.");
    }

    println!();
    println!("Setup complete.");
    Ok(())
}

/// Prints a prompt and reads one trimmed line from stdin.
fn prompt_line(prompt: &str) -> Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_owned())
}

/// Prints a yes/no prompt (defaulting to no) and returns `true` for `y` or `yes`.
fn prompt_yes_no(prompt: &str) -> Result<bool> {
    let answer = prompt_line(prompt)?;
    Ok(matches!(answer.to_ascii_lowercase().as_str(), "y" | "yes"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::try_acquire_lock_at;

    /// Verifies shell command quoting for paths with and without spaces.
    #[test]
    fn formats_command_with_space_quoting() {
        assert_eq!(
            format_command(Path::new("/usr/local/bin/tokenTracker-collector"), "run"),
            "/usr/local/bin/tokenTracker-collector run"
        );
        assert_eq!(
            format_command(
                Path::new("C:\\Program Files\\Token Tracker\\tokenTracker-app.exe"),
                "agy-statusline"
            ),
            "\"C:\\Program Files\\Token Tracker\\tokenTracker-app.exe\" agy-statusline"
        );
    }

    /// Verifies systemd unit rendering points `ExecStart` at the target binary's subcommand.
    #[test]
    fn renders_systemd_unit_with_exec_start() {
        let unit = render_systemd_unit(Path::new("/home/user/.local/bin/tokenTracker-collector"));
        assert!(unit.contains("ExecStart=/home/user/.local/bin/tokenTracker-collector run"));
        assert!(unit.contains("WantedBy=default.target"));

        let agg_unit = render_systemd_unit_for(
            ServiceTarget::Aggregator,
            Path::new("/home/user/.local/bin/tokenTracker-app"),
        );
        assert!(agg_unit.contains("ExecStart=/home/user/.local/bin/tokenTracker-app aggregator"));
        assert!(agg_unit.contains("Description=Token Tracker Local Aggregator"));
    }

    /// Verifies `agy` settings.json merge, overwrite protection, and clean removal.
    #[test]
    fn configures_and_removes_agy_statusline_preserving_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        fs::write(
            &settings,
            r#"{"model":"gemini-2.5-pro","statusLine":{"type":"command","command":"custom-bar"}}"#,
        )
        .unwrap();

        assert!(matches!(
            inspect_agy_statusline_at(&settings),
            AgyStatuslineState::ConfiguredByOther { ref command } if command == "custom-bar"
        ));

        let exe = Path::new("/opt/tokenTracker-app");
        // Refuses to silently overwrite another custom statusLine.
        assert!(configure_agy_statusline_at(&settings, exe, false).is_err());

        // Overwrites when explicitly confirmed while preserving unrelated keys.
        configure_agy_statusline_at(&settings, exe, true).unwrap();
        assert!(matches!(
            inspect_agy_statusline_at(&settings),
            AgyStatuslineState::ConfiguredByTokenTracker { ref command } if command == "/opt/tokenTracker-app agy-statusline"
        ));
        let parsed: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(parsed["model"], "gemini-2.5-pro");

        // Removal drops statusLine while keeping other keys intact.
        assert!(remove_agy_statusline_at(&settings).unwrap());
        assert_eq!(
            inspect_agy_statusline_at(&settings),
            AgyStatuslineState::NotConfigured
        );
        let parsed: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(parsed["model"], "gemini-2.5-pro");
    }

    /// Verifies the collector lockfile prevents two concurrent acquisitions and releases on drop.
    #[test]
    fn collector_lock_prevents_duplicate_instances() {
        let dir = tempfile::tempdir().unwrap();
        let lock_file = dir.path().join("collector.lock");

        let first = try_acquire_lock_at(&lock_file).unwrap();
        assert!(first.is_some());

        let second = try_acquire_lock_at(&lock_file).unwrap();
        assert!(second.is_none());

        drop(first);
        let third = try_acquire_lock_at(&lock_file).unwrap();
        assert!(third.is_some());
    }
}
