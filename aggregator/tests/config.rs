use std::process::Command;

/// Starts the real binary against the fixture with inherited configuration removed.
fn aggregator() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_token-tracker-aggregator"));
    command
        .current_dir("tests/fixtures/config")
        .env_remove("TOKEN_TRACKER_LISTEN")
        .env_remove("TOKEN_TRACKER_BIND_ADDRESS")
        .env_remove("TOKEN_TRACKER_PORT")
        .env_remove("TOKEN_TRACKER_DATABASE_PATH");
    command
}

/// Verifies an invalid port in the working directory's .env is reported at startup.
#[test]
fn invalid_dotenv_port_is_reported() {
    let output = aggregator().output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Invalid TOKEN_TRACKER_PORT"));
}

/// Verifies a process environment override passes port validation and reaches database validation.
#[test]
fn environment_overrides_dotenv_port() {
    let output = aggregator()
        .env("TOKEN_TRACKER_PORT", "8787")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("TOKEN_TRACKER_DATABASE_PATH"));
}

/// Verifies startup fails clearly when required settings are absent.
#[test]
fn missing_settings_are_reported() {
    let empty_dir = tempfile::tempdir().unwrap();
    let output = aggregator().current_dir(empty_dir.path()).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Missing TOKEN_TRACKER_BIND_ADDRESS"));
}
