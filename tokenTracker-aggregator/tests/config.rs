use std::{fs, path::Path, process::Command};

/// Starts the real binary in `dir` with inherited configuration removed.
fn aggregator(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tokenTracker-aggregator"));
    command
        .current_dir(dir)
        .env_remove("TOKEN_TRACKER_LISTEN")
        .env_remove("TOKEN_TRACKER_BIND_ADDRESS")
        .env_remove("TOKEN_TRACKER_PORT")
        .env_remove("TOKEN_TRACKER_DATABASE_PATH");
    command
}

/// Creates a temporary working directory containing a `.env` file with an invalid port.
fn invalid_port_fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(".env"),
        "TOKEN_TRACKER_BIND_ADDRESS=127.0.0.1\nTOKEN_TRACKER_PORT=not-a-port\nTOKEN_TRACKER_DATABASE_PATH=\n",
    )
    .unwrap();
    dir
}

/// Verifies an invalid port in the working directory's .env is reported at startup.
#[test]
fn invalid_dotenv_port_is_reported() {
    let fixture = invalid_port_fixture();
    let output = aggregator(fixture.path()).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Invalid TOKEN_TRACKER_PORT"));
}

/// Verifies a process environment override passes port validation and reaches database validation.
#[test]
fn environment_overrides_dotenv_port() {
    let fixture = invalid_port_fixture();
    let output = aggregator(fixture.path())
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
    let output = aggregator(empty_dir.path()).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Missing TOKEN_TRACKER_BIND_ADDRESS"));
}
