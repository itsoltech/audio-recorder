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

    settings.favorites.insert(Session::new("Interview").id);
    settings.quick_sessions.insert(Session::new("Microphone").id);
    settings.quick_shortcut = true;
    let bytes = serde_json::to_vec(&settings).unwrap();
    assert_eq!(serde_json::from_slice::<Settings>(&bytes).unwrap(), settings);
}
