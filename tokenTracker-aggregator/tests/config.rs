use std::{fs, path::Path, process::Command};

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

fn invalid_port_fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(".env"),
        "TOKEN_TRACKER_BIND_ADDRESS=127.0.0.1\nTOKEN_TRACKER_PORT=not-a-port\nTOKEN_TRACKER_DATABASE_PATH=\n",
    )
    .unwrap();
    dir
}

#[test]
fn invalid_dotenv_port_is_reported() {
    let fixture = invalid_port_fixture();
    let output = aggregator(fixture.path()).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Invalid TOKEN_TRACKER_PORT"));
}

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

#[test]
fn missing_settings_are_reported() {
    let empty_dir = tempfile::tempdir().unwrap();
    let output = aggregator(empty_dir.path()).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Missing TOKEN_TRACKER_BIND_ADDRESS"));
}
