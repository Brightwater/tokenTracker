use crate::Result;
use reqwest::Url;
use std::{
    env, fs,
    io::{ErrorKind, Write},
    net::Ipv6Addr,
    path::{Path, PathBuf},
};

const DEFAULT_URL: &str = "http://127.0.0.1:8787";
const ENV_VAR: &str = "TOKEN_TRACKER_AGGREGATOR_URL";

/// Where the active aggregator URL was loaded from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Environment,
    File,
    Default,
}

impl Source {
    /// Returns a human-readable label for display in `collector-probe config`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Environment => ENV_VAR,
            Self::File => "config file",
            Self::Default => "default",
        }
    }
}

/// Resolved aggregator endpoint along with its source and config file path.
pub struct ResolvedUrl {
    pub url: Url,
    pub source: Source,
    pub config_path: Option<PathBuf>,
}

/// Locates the shared aggregator URL file in the user's platform configuration directory.
pub fn config_path() -> Result<PathBuf> {
    dirs::config_dir()
        .map(|dir| dir.join("token-tracker").join("server-url"))
        .ok_or_else(|| "user configuration directory is unavailable".into())
}

/// Loads the aggregator URL using environment override, saved config file, then loopback default.
pub fn load_aggregator_url() -> Result<ResolvedUrl> {
    let path = config_path().ok();
    if let Ok(raw) = env::var(ENV_VAR)
        && !raw.trim().is_empty()
    {
        return Ok(ResolvedUrl {
            url: parse_address(&raw)?,
            source: Source::Environment,
            config_path: path,
        });
    }

    if let Some(ref file_path) = path
        && let Some(url) = read_url_file(file_path)?
    {
        return Ok(ResolvedUrl {
            url,
            source: Source::File,
            config_path: path,
        });
    }

    Ok(ResolvedUrl {
        url: parse_address(DEFAULT_URL)?,
        source: Source::Default,
        config_path: path,
    })
}

/// Parses either a full URL or a bare `host:port` string into a validated HTTP(S) URL.
pub fn parse_address(value: &str) -> Result<Url> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("aggregator address must not be empty".into());
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    validate_url(&with_scheme)
}

/// Combines a host/IP (including bare IPv6) and port into a validated HTTP(S) URL.
pub fn parse_host_port(host: &str, port: &str) -> Result<Url> {
    let host = host.trim();
    if host.is_empty() {
        return Err("aggregator host must not be empty".into());
    }
    let port = port
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|port| *port > 0)
        .ok_or("port must be between 1 and 65535")?;
    let base = if host.parse::<Ipv6Addr>().is_ok() {
        format!("http://[{host}]")
    } else if host.contains("://") {
        host.to_owned()
    } else {
        format!("http://{host}")
    };
    let mut url = validate_url(&base)?;
    url.set_port(Some(port))
        .map_err(|()| "invalid aggregator port")?;
    Ok(url)
}

/// Saves the validated aggregator URL to the user's config file atomically.
pub fn save_aggregator_url(url: &Url) -> Result<PathBuf> {
    let path = config_path()?;
    write_url_file(&path, url)?;
    Ok(path)
}

/// Runs the `collector-probe config` subcommand to display or update the aggregator address.
pub fn run_command(args: &[String]) -> Result<()> {
    match args {
        [] => {
            let resolved = load_aggregator_url()?;
            println!(
                "Aggregator URL: {} (from {})",
                resolved.url,
                resolved.source.label()
            );
            if let Some(path) = resolved.config_path {
                println!("Config file: {}", path.display());
            }
            Ok(())
        }
        [address] => {
            let url = parse_address(address)?;
            persist_and_print(&url)
        }
        [host, port] => {
            let url = parse_host_port(host, port)?;
            persist_and_print(&url)
        }
        _ => Err("usage: collector-probe config [<host> <port> | <url>]".into()),
    }
}

/// Persists `url` and prints confirmation, noting if an environment override is currently active.
fn persist_and_print(url: &Url) -> Result<()> {
    let path = save_aggregator_url(url)?;
    println!("Saved aggregator URL: {url}");
    println!("Config file: {}", path.display());
    if let Ok(override_url) = env::var(ENV_VAR)
        && !override_url.trim().is_empty()
    {
        println!("Note: {ENV_VAR} is currently set and will override the saved file.");
    }
    Ok(())
}

/// Reads and validates a saved URL file, returning `None` when the file does not exist yet.
fn read_url_file(path: &Path) -> Result<Option<Url>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(parse_address(&content)?)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read {}: {error}", path.display()).into()),
    }
}

/// Atomically writes `url` to `path`, creating parent directories when needed.
fn write_url_file(path: &Path, url: &Url) -> Result<()> {
    let dir = path
        .parent()
        .ok_or("invalid configuration path without parent directory")?;
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(temp, "{url}")?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// Accepts HTTP(S) URLs with a host and no embedded credentials, query string, or fragment.
fn validate_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).map_err(|_| format!("invalid aggregator URL: {raw}"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("aggregator URL must be an HTTP or HTTPS address without credentials, query, or fragment".into());
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::{parse_address, parse_host_port, read_url_file, write_url_file};

    /// Verifies IPv4, IPv6, hostname, and invalid port handling for `host` + `port` inputs.
    #[test]
    fn parses_host_and_port_variants() {
        assert_eq!(
            parse_host_port("192.168.1.50", "8787").unwrap().as_str(),
            "http://192.168.1.50:8787/"
        );
        assert_eq!(
            parse_host_port("::1", "9000").unwrap().as_str(),
            "http://[::1]:9000/"
        );
        assert_eq!(
            parse_host_port("https://tracker.local", "8443")
                .unwrap()
                .as_str(),
            "https://tracker.local:8443/"
        );
        assert!(parse_host_port("192.168.1.50", "0").is_err());
        assert!(parse_host_port("192.168.1.50", "not-a-port").is_err());
    }

    /// Verifies bare `host:port` and full URL parsing while rejecting credentials or queries.
    #[test]
    fn parses_single_address_and_rejects_unsafe_urls() {
        assert_eq!(
            parse_address("10.0.0.5:8787").unwrap().as_str(),
            "http://10.0.0.5:8787/"
        );
        assert_eq!(
            parse_address("https://tracker.internal:9443")
                .unwrap()
                .as_str(),
            "https://tracker.internal:9443/"
        );
        assert!(parse_address("http://user:pass@10.0.0.5:8787").is_err());
        assert!(parse_address("http://10.0.0.5:8787?foo=bar").is_err());
    }

    /// Verifies atomic save and reload round-trip on disk.
    #[test]
    fn saves_and_reloads_url_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token-tracker").join("server-url");
        assert!(read_url_file(&path).unwrap().is_none());

        let url = parse_host_port("192.168.1.25", "8787").unwrap();
        write_url_file(&path, &url).unwrap();
        assert_eq!(read_url_file(&path).unwrap(), Some(url));
    }
}
