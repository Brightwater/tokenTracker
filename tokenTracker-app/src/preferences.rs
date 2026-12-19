use std::{fs, io::ErrorKind};

/// Saved desktop UI preferences stored alongside `server-url`.
#[derive(Debug, Clone, PartialEq)]
pub struct UiPreferences {
    /// Theme mode index: 0 = Light, 1 = Dark, 2 = OLED.
    pub theme_mode: i32,
    /// Global UI scale factor (0.85 ..= 1.50).
    pub ui_scale: f32,
    /// Default time range index: 0 = 24H, 1 = 7D, 2 = 30D, 3 = All.
    pub default_range: i32,
    /// Whether the bundled in-app local collector is enabled while the UI is open.
    pub local_collector: bool,
    /// Whether the bundled in-app local aggregator is enabled (off by default for remote/Docker users).
    pub local_aggregator: bool,
}

impl Default for UiPreferences {
    /// Returns the default dark greyish-green theme, 100% scale, 7D overview range, and bundled services off.
    fn default() -> Self {
        Self {
            theme_mode: 1,
            ui_scale: 1.0,
            default_range: 1,
            local_collector: false,
            local_aggregator: false,
        }
    }
}

/// Loads saved UI preferences, returning defaults when the file does not exist yet.
pub fn load() -> UiPreferences {
    let Ok(file_path) = crate::config_file_path("ui-settings") else {
        return UiPreferences::default();
    };
    let content = match fs::read_to_string(file_path) {
        Ok(content) => content,
        Err(error) if error.kind() == ErrorKind::NotFound => return UiPreferences::default(),
        Err(_) => return UiPreferences::default(),
    };
    parse(&content)
}

/// Parses key=value lines into clamped UI preferences, ignoring unknown or malformed lines.
pub fn parse(content: &str) -> UiPreferences {
    let mut prefs = UiPreferences::default();
    for line in content.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "theme" => {
                prefs.theme_mode = match value.trim() {
                    "light" => 0,
                    "dark" => 1,
                    "oled" => 2,
                    _ => prefs.theme_mode,
                };
            }
            "scale" => {
                if let Ok(scale) = value.trim().parse::<f32>()
                    && scale.is_finite()
                {
                    prefs.ui_scale = scale.clamp(0.85, 1.50);
                }
            }
            "range" => {
                prefs.default_range = match value.trim() {
                    "24h" => 0,
                    "7d" => 1,
                    "30d" => 2,
                    "all" => 3,
                    _ => prefs.default_range,
                };
            }
            "local_collector" => {
                prefs.local_collector = match value.trim() {
                    "true" | "1" | "yes" => true,
                    "false" | "0" | "no" => false,
                    _ => prefs.local_collector,
                };
            }
            "local_aggregator" => {
                prefs.local_aggregator = match value.trim() {
                    "true" | "1" | "yes" => true,
                    "false" | "0" | "no" => false,
                    _ => prefs.local_aggregator,
                };
            }
            _ => {}
        }
    }
    prefs
}

/// Serializes UI preferences into a compact human-readable key=value format.
pub fn format(prefs: &UiPreferences) -> String {
    let theme = match prefs.theme_mode {
        0 => "light",
        2 => "oled",
        _ => "dark",
    };
    let range = match prefs.default_range {
        0 => "24h",
        2 => "30d",
        3 => "all",
        _ => "7d",
    };
    format!(
        "theme={theme}\nscale={:.2}\nrange={range}\nlocal_collector={}\nlocal_aggregator={}\n",
        prefs.ui_scale.clamp(0.85, 1.50),
        prefs.local_collector,
        prefs.local_aggregator
    )
}

/// Atomically persists UI preferences next to `server-url`.
pub fn save(prefs: &UiPreferences) -> Result<(), String> {
    let file_path = crate::config_file_path("ui-settings")?;
    crate::write_atomic_text(&file_path, &format(prefs))
}
