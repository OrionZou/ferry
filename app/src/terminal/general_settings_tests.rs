use serde_json::json;
use settings_value::SettingsValue;

use super::DefaultSessionMode;

#[test]
fn default_session_mode_serde_keeps_current_modes() {
    for mode in [
        DefaultSessionMode::Terminal,
        DefaultSessionMode::TabConfig,
        DefaultSessionMode::DockerSandbox,
    ] {
        let stored = serde_json::to_string(&mode).unwrap();
        assert_eq!(
            serde_json::from_str::<DefaultSessionMode>(&stored).unwrap(),
            mode
        );
    }
    assert_eq!(
        serde_json::to_string(&DefaultSessionMode::TabConfig).unwrap(),
        "\"TabConfig\""
    );
}

/// Values written by builds that still had agent sessions must load as `Terminal`.
#[test]
fn default_session_mode_serde_maps_removed_modes_to_terminal() {
    for stored in ["\"Agent\"", "\"CloudAgent\"", "\"SomethingElse\""] {
        assert_eq!(
            serde_json::from_str::<DefaultSessionMode>(stored).unwrap(),
            DefaultSessionMode::Terminal
        );
    }
}

#[test]
fn default_session_mode_file_value_round_trips_current_modes() {
    assert_eq!(
        DefaultSessionMode::Terminal.to_file_value(),
        json!("terminal")
    );
    assert_eq!(
        DefaultSessionMode::TabConfig.to_file_value(),
        json!("tab_config")
    );
    assert_eq!(
        DefaultSessionMode::DockerSandbox.to_file_value(),
        json!("docker_sandbox")
    );
    for mode in [
        DefaultSessionMode::Terminal,
        DefaultSessionMode::TabConfig,
        DefaultSessionMode::DockerSandbox,
    ] {
        assert_eq!(
            DefaultSessionMode::from_file_value(&mode.to_file_value()),
            Some(mode)
        );
    }
}

/// The settings file of an older build may say `agent` or `cloud_agent`.
#[test]
fn default_session_mode_file_value_maps_removed_modes_to_terminal() {
    for stored in ["agent", "cloud_agent", "something_else"] {
        assert_eq!(
            DefaultSessionMode::from_file_value(&json!(stored)),
            Some(DefaultSessionMode::Terminal)
        );
    }
}
