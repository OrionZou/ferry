use super::*;

#[test]
fn device_id_is_created_once_and_kept() {
    let dir = std::env::temp_dir().join(format!("ferry_device_id_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let first = load_or_create_device_id(&dir);
    assert!(uuid::Uuid::parse_str(&first).is_ok());
    assert_eq!(load_or_create_device_id(&dir), first);

    std::fs::write(dir.join("device_id"), "not a uuid").unwrap();
    let replaced = load_or_create_device_id(&dir);
    assert_ne!(replaced, first);
    assert!(uuid::Uuid::parse_str(&replaced).is_ok());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn visitors_become_rows_of_this_device() {
    let status: LocalWorkerStatus = serde_json::from_value(serde_json::json!({
        "machine_hash": "aa",
        "visitors": [{
            "key": "machine:bb:me", "machine_hash": "bb", "hostname": "laptop",
            "username": "me", "app": "cli", "first_seen_unix": 1796300000,
            "last_seen_unix": 1796330000, "attaches": 3
        }, {
            "key": "device:d1", "device_id": "d1", "hostname": "mac", "username": "me",
            "app": "ferry", "first_seen_unix": 0, "last_seen_unix": 0
        }]
    }))
    .unwrap();
    assert_eq!(status.machine_hash.as_deref(), Some("aa"));
    let (rows, keys) = visitor_rows("dev", &status.visitors);
    assert_eq!(keys, ["machine:bb:me", "device:d1"]);
    assert_eq!(rows[0]["device"], "dev");
    assert_eq!(rows[0]["visitor_device_id"], "");
    assert_eq!(rows[0]["attaches"], 3);
    assert!(rows[0]["last_seen"]
        .as_str()
        .unwrap()
        .starts_with("2026-12-"));
    assert_eq!(rows[1]["visitor_device_id"], "d1");
    assert_eq!(rows[1]["machine_hash"], "");
}

#[test]
fn worker_errors_are_its_last_line() {
    assert_eq!(
        worker_error_message(
            "ssh: warning\nferry-remote: there is no session named \"x\"\n\n",
            Some(1)
        ),
        "there is no session named \"x\""
    );
    assert_eq!(
        worker_error_message("Connection closed by 10.0.0.2 port 22\n", Some(255)),
        "Connection closed by 10.0.0.2 port 22"
    );
}

#[test]
fn a_silent_worker_error_gives_the_exit_code() {
    assert_eq!(
        worker_error_message("  \n", Some(3)),
        "ferry-remote exited with code 3"
    );
    assert_eq!(
        worker_error_message("", None),
        "ferry-remote exited with code -1"
    );
}
