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
