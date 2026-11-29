use token_tracker_demo::connection;

/// Checks editable LAN, TLS and IPv6 endpoints and rejects invalid ports or credentials.
#[test]
fn addresses_round_trip_through_the_editor() {
    for (host, port, want) in [
        ("192.168.1.20", "8787", "http://192.168.1.20:8787/"),
        ("::1", "80", "http://[::1]/"),
        (
            "https://example.test/tracker",
            "443",
            "https://example.test/tracker",
        ),
    ] {
        let url = connection::from_fields(host, port).unwrap();
        assert_eq!(url.as_str(), want);
        let (address, port) = connection::fields(&url);
        assert_eq!(connection::from_fields(&address, &port).unwrap(), url);
    }
    assert!(connection::from_fields("http://user:pass@example.test", "80").is_err());
    assert!(connection::from_fields("example.test", "65536").is_err());
    assert!(connection::from_fields("example.test", "0").is_err());
}

/// Exercises the saved URL on an isolated config directory in a fresh process.
#[cfg(target_os = "linux")]
#[test]
fn preference_survives_restart() {
    if std::env::var_os("TOKEN_TRACKER_TEST_CHILD").is_some() {
        let url = connection::from_fields("localhost", "9000").unwrap();
        connection::save(&url).unwrap();
        assert_eq!(connection::load().unwrap(), url);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "preference_survives_restart"])
        .env("TOKEN_TRACKER_TEST_CHILD", "1")
        .env("XDG_CONFIG_HOME", dir.path())
        .status()
        .unwrap();
    assert!(result.success());
}
