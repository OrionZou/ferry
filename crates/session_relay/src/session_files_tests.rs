use super::*;

fn file(key: &str) -> HandedFile {
    HandedFile {
        key: key.to_owned(),
        name: "截图.png".to_owned(),
    }
}

#[test]
fn accepts_plain_keys() {
    assert!(check_files(&[file("k1a2-b_3.png"), file("X")]).is_ok());
}

#[test]
fn refuses_keys_that_are_not_plain_names() {
    for key in [
        "",
        ".hidden",
        "a/b",
        "../x",
        "名字",
        "a b",
        &"k".repeat(101),
    ] {
        assert!(check_files(&[file(key)]).is_err(), "{key:?}");
    }
}

#[test]
fn refuses_no_files_or_too_many() {
    assert!(check_files(&[]).is_err());
    let many: Vec<_> = (0..=MAX_FILES).map(|i| file(&format!("k{i}"))).collect();
    assert!(check_files(&many).is_err());
    assert!(check_files(&many[..MAX_FILES]).is_ok());
}

#[test]
fn objects_are_in_the_uploaders_folder_of_the_session() {
    assert_eq!(object_path("s-1", "u-2", "k.png"), "s-1/u-2/k.png");
}

#[test]
fn outcomes_travel_as_json() {
    let outcome = Outcome::Pasted {
        paths: vec!["~/.ferry-remote/clipboard/a.png".to_owned()],
        typed: false,
    };
    let json = serde_json::to_value(&outcome).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"Pasted": {"paths": ["~/.ferry-remote/clipboard/a.png"], "typed": false}})
    );
    let failed: Outcome =
        serde_json::from_value(serde_json::json!({"Failed": {"error": "x"}})).unwrap();
    assert_eq!(
        failed,
        Outcome::Failed {
            error: "x".to_owned()
        }
    );
}
