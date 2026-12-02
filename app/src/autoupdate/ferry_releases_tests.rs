use super::*;

#[test]
fn orders_by_the_semantic_version_then_the_commit_count() {
    assert_eq!(version_key("0.1.0+1277.geb385556"), Some((0, 1, 0, 1277)));
    assert_eq!(version_key("v0.1.0+1277.geb385556"), Some((0, 1, 0, 1277)));
    assert_eq!(
        version_key("0.1.0+1277.geb385556.dirty"),
        Some((0, 1, 0, 1277))
    );
    assert_eq!(version_key("0.2.0"), Some((0, 2, 0, 0)));
    assert_eq!(version_key("v0.2026.01.01.08.00.stable_00"), None);
    assert_eq!(version_key("garbage"), None);

    assert_eq!(
        is_newer("0.1.0+1280.gaaaaaaaa", "0.1.0+1277.geb385556"),
        Some(true)
    );
    assert_eq!(
        is_newer("0.1.0+1275.g6c9475de", "0.1.0+1277.geb385556"),
        Some(false)
    );
    assert_eq!(
        is_newer("0.2.0+1.gaaaaaaaa", "0.1.0+1277.geb385556"),
        Some(true)
    );
    assert_eq!(is_newer("0.1.0+1277.geb385556", "dev"), None);
}

#[test]
fn escapes_the_plus_in_asset_urls() {
    assert_eq!(
        assets_url("0.1.0+1277.geb385556"),
        "https://github.com/OrionZou/ferry/releases/download/v0.1.0%2B1277.geb385556"
    );
}
