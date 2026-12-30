use ar_graph::{RecordFormat, Session};
use ar_library::{Settings, ThemePref};

#[test]
fn existing_settings_gain_local_quick_record_preferences() {
    let mut settings: Settings = serde_json::from_str(
        r#"{
        "recordings_folder": "My Takes",
        "default_format": {"codec": "flac", "bits": 24},
        "theme": "dark",
        "snap_to_grid": false,
        "suggest_recording": false
    }"#,
    )
    .unwrap();
    assert_eq!(settings.recordings_folder, std::path::Path::new("My Takes"));
    assert_eq!(settings.default_format, RecordFormat::Flac { bits: 24 });
    assert_eq!(settings.theme, ThemePref::Dark);
    assert!(!settings.snap_to_grid && !settings.suggest_recording);
    assert!(settings.favorites.is_empty() && settings.quick_sessions.is_empty());
    assert!(!settings.quick_shortcut);
    assert!(!settings.run_in_background);
    assert_eq!(settings.update_checks, ar_library::UpdateChecks::default());

    settings.favorites.insert(Session::new("Interview").id);
    settings.quick_sessions.insert(Session::new("Microphone").id);
    settings.quick_shortcut = true;
    settings.run_in_background = true;
    let bytes = serde_json::to_vec(&settings).unwrap();
    assert_eq!(serde_json::from_slice::<Settings>(&bytes).unwrap(), settings);
}

#[test]
fn update_check_preferences_survive_restarts_and_invalid_schedules_default_to_never() {
    use ar_library::{UpdateChecks, UpdateInterval};
    let mut json = serde_json::json!({
        "recordings_folder": "My Takes",
        "default_format": {"codec": "flac", "bits": 24},
        "theme": "dark"
    });
    for value in [
        serde_json::Value::Null,
        serde_json::json!("unknown"),
        serde_json::json!({"hours":0}),
        serde_json::json!({"hours":24}),
    ] {
        json["update_checks"] = serde_json::json!({"interval":value});
        let settings: Settings = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(settings.update_checks, UpdateChecks::default());
        assert_eq!(settings.theme, ThemePref::Dark);
    }
    let mut settings: Settings = serde_json::from_value(json).unwrap();
    settings.update_checks = UpdateChecks {
        interval: UpdateInterval::Hours(6),
        checked_at: Some(1_800_000_000),
        available: Some("0.6.0".into()),
    };
    let restored: Settings = serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
    assert_eq!(restored, settings);
}
