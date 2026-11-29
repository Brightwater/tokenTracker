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
            let address = required_setting("TOKEN_TRACKER_BIND_ADDRESS")?
                .parse()
                .map_err(|error| format!("Invalid TOKEN_TRACKER_BIND_ADDRESS: {error}"))?;
            let port = required_setting("TOKEN_TRACKER_PORT")?
                .parse()
                .map_err(|error| format!("Invalid TOKEN_TRACKER_PORT: {error}"))?;
            SocketAddr::new(address, port)
        }
        Err(error) => return Err(error.into()),
    };

    let database_path = required_setting("TOKEN_TRACKER_DATABASE_PATH")?;

    Ok(Config {
        listen_address,
        database_path: database_path.into(),
    })
}

/// Returns a required non-empty setting from the environment.
fn required_setting(name: &str) -> Result<String, Box<dyn Error>> {
    match env::var(name) {
        Ok(value) if !value.is_empty() => Ok(value),
        Ok(_) => Err(format!("{name} must not be empty").into()),
        Err(env::VarError::NotPresent) => Err(format!(
            "Missing {name}; copy .env.example to .env or set it in the environment"
        )
        .into()),
        Err(error) => Err(error.into()),
    }
}
