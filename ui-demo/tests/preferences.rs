use token_tracker_demo::preferences::{self, UiPreferences};

/// Verifies round-trip serialization, clamping, and unknown-key tolerance for saved UI preferences.
#[test]
fn parses_and_clamps_saved_ui_preferences() {
    let saved = UiPreferences {
        theme_mode: 2,
        ui_scale: 1.25,
        default_range: 2,
    };
    let text = preferences::format(&saved);
    assert_eq!(preferences::parse(&text), saved);

    let clamped = preferences::parse("theme=light\nscale=9.5\nrange=all\nunknown=ignored\n");
    assert_eq!(clamped.theme_mode, 0);
    assert!((clamped.ui_scale - 1.50).abs() < 1e-6);
    assert_eq!(clamped.default_range, 3);
}
