use std::{env, error::Error, io, net::SocketAddr, path::PathBuf};

pub struct Config {
    pub listen_address: SocketAddr,
    pub database_path: PathBuf,
}

/// Loads startup settings from the environment and fills missing values from the local .env file.
pub fn load() -> Result<Config, Box<dyn Error>> {
    match dotenvy::from_path(".env") {
        Ok(()) => {}
        Err(dotenvy::Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    let listen_address = match env::var("TOKEN_TRACKER_LISTEN") {
        Ok(address) => address
            .parse()
            .map_err(|error| format!("Invalid TOKEN_TRACKER_LISTEN: {error}"))?,
        Err(env::VarError::NotPresent) => {
            let address = setting("TOKEN_TRACKER_BIND_ADDRESS", "0.0.0.0")?
                .parse()
                .map_err(|error| format!("Invalid TOKEN_TRACKER_BIND_ADDRESS: {error}"))?;
            let port = setting("TOKEN_TRACKER_PORT", "8787")?
                .parse()
                .map_err(|error| format!("Invalid TOKEN_TRACKER_PORT: {error}"))?;
            SocketAddr::new(address, port)
        }
        Err(error) => return Err(error.into()),
    };

    let database_path = setting("TOKEN_TRACKER_DATABASE_PATH", "token-tracker.sqlite3")?;
    if database_path.is_empty() {
        return Err("TOKEN_TRACKER_DATABASE_PATH must contain a file path".into());
    }

    Ok(Config {
        listen_address,
        database_path: database_path.into(),
    })
}

/// Returns a setting's value or its default when absent.
fn setting(name: &str, default: &str) -> Result<String, env::VarError> {
    match env::var(name) {
        Err(env::VarError::NotPresent) => Ok(default.to_owned()),
        result => result,
    }
}
