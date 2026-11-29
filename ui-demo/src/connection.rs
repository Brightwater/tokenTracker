use reqwest::Url;
use std::{
    env, fs,
    io::{ErrorKind, Write},
    net::Ipv6Addr,
    path::PathBuf,
};

pub const DEFAULT: &str = "http://127.0.0.1:8787";

/// Locates the connection preference in the desktop user's platform configuration directory.
fn path() -> Result<PathBuf, String> {
    dirs::config_dir()
        .map(|p| p.join("token-tracker").join("server-url"))
        .ok_or_else(|| "User configuration directory unavailable".into())
}

/// Loads the saved endpoint, falling back to the environment and then loopback on first launch.
pub fn load() -> Result<Url, String> {
    let value = match fs::read_to_string(path()?) {
        Ok(value) => value,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            env::var("TOKEN_TRACKER_AGGREGATOR_URL").unwrap_or_else(|_| DEFAULT.into())
        }
        Err(error) => return Err(format!("Cannot read server setting: {error}")),
    };
    endpoint(value.trim())
}

/// Accepts HTTP endpoints without embedded credentials, query parameters, or fragments.
fn endpoint(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "Enter a valid server address".to_string())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Enter an HTTP or HTTPS server address".into());
    }
    Ok(url)
}

/// Combines the editable host and port, including bare IPv6 addresses.
pub fn from_fields(host: &str, port: &str) -> Result<Url, String> {
    let host = host.trim();
    let port = port
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|p| *p > 0)
        .ok_or_else(|| "Port must be between 1 and 65535".to_string())?;
    let value = if host.parse::<Ipv6Addr>().is_ok() {
        format!("http://[{host}]")
    } else if host.contains("://") {
        host.to_owned()
    } else {
        format!("http://{host}")
    };
    let mut url = endpoint(&value)?;
    url.set_port(Some(port))
        .map_err(|_| "Invalid server port".to_string())?;
    Ok(url)
}

/// Splits the active URL back into the editable address and port.
pub fn fields(url: &Url) -> (String, String) {
    let port = url.port_or_known_default().unwrap_or(8787).to_string();
    let mut host = url.clone();
    let _ = host.set_port(None);
    (host.as_str().trim_end_matches('/').to_owned(), port)
}

/// Atomically replaces the saved endpoint after validation.
pub fn save(url: &Url) -> Result<(), String> {
    let path = path()?;
    let dir = path.parent().ok_or("Invalid configuration path")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    writeln!(file, "{url}").map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}
