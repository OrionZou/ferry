use super::*;

#[test]
fn encodes_names_for_urls() {
    assert_eq!(encode("20261202-1.png"), "20261202-1.png");
    assert_eq!(encode("a b"), "a%20b");
    assert_eq!(encode("截图.png"), "%E6%88%AA%E5%9B%BE.png");
    assert_eq!(encode("\"a\",\"b\""), "%22a%22%2C%22b%22");
}

#[test]
fn reads_clipboard_rows() {
    let rows = serde_json::json!([
        {"name": "a.png", "size": 3, "sha256": "ab", "last_used": "2026-12-02T08:00:00+00:00"}
    ]);
    let items: Vec<ClipboardItem> = serde_json::from_value(rows).unwrap();
    assert_eq!(items[0].name, "a.png");
    assert_eq!(items[0].size, 3);
}

#[test]
fn rejects_names_that_reach_elsewhere() {
    assert!(check_name("ok.png").is_ok());
    assert!(check_name("../x").is_err());
    assert!(check_name(".hidden").is_err());
    assert!(check_name("").is_err());
}
