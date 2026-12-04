use super::*;

#[test]
fn defaults_when_empty() {
    let (config, warnings) = parse("");
    assert_eq!(config, Config::default());
    assert!(warnings.is_empty());
    assert_eq!(config.output_log_bytes(), 10 << 20);
    assert_eq!(
        config.reclaim_after(),
        Some(std::time::Duration::from_secs(7 * 24 * 3600))
    );
}

#[test]
fn reads_every_setting() {
    let (config, warnings) = parse(
        "# a comment\n\
         max_sessions = 4   # trailing comment\n\
         output_log_mb = 2\n\
         reclaim_detached_after_hours = 0\n\
         udp = false\n\
         udp_ports = \"62000-62010\"\n\
         redact_output = false\n",
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        config,
        Config {
            max_sessions: 4,
            output_log_mb: 2,
            reclaim_detached_after_hours: 0,
            udp: false,
            udp_ports: (62000, 62010),
            redact_output: false,
        }
    );
    assert_eq!(config.reclaim_after(), None);
}

#[test]
fn round_trips_its_own_text() {
    let config = Config {
        max_sessions: 32,
        output_log_mb: 64,
        reclaim_detached_after_hours: 24,
        udp: true,
        udp_ports: (60001, 60100),
        redact_output: false,
    };
    let (parsed, warnings) = parse(&config.to_toml());
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(parsed, config);
}

#[test]
fn bad_values_keep_their_defaults() {
    let (config, warnings) = parse(
        "max_sessions = 0\n\
         output_log_mb = lots\n\
         udp_ports = \"61000-60001\"\n\
         colour = \"red\"\n\
         nonsense\n",
    );
    assert_eq!(config, Config::default());
    assert_eq!(warnings.len(), 5, "{warnings:?}");
}

#[test]
fn ports_off_turns_udp_off() {
    let (config, _) = parse("udp_ports = \"off\"\n");
    assert!(!config.udp);
}

#[test]
fn redacts_output_unless_turned_off() {
    assert!(parse("").0.redact_output);
    assert!(!parse("redact_output = false\n").0.redact_output);
    // A daemon that does not know the setting sends settings without it.
    let older = r#"{"max_sessions":16,"output_log_mb":10,"reclaim_detached_after_hours":168,"udp":true,"udp_ports":[60001,61000]}"#;
    let config: Config = serde_json::from_str(older).unwrap();
    assert!(config.redact_output);
}
