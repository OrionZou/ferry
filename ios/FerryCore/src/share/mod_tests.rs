use super::shared_session_id;

#[test]
fn finds_the_session_in_links_and_messages() {
    let id = "0f8fad5b-d9cb-469f-a165-70867728950e";
    for text in [
        format!("https://ferry-share-hhr.pages.dev/shared_session/{id}"),
        format!("ferry://shared_session/{id}?x=1"),
        format!("Join me: https://ferry-share-hhr.pages.dev/shared_session/{id} thanks"),
        id.to_owned(),
    ] {
        assert_eq!(shared_session_id(text).as_deref(), Some(id));
    }
    assert_eq!(shared_session_id("no link here".to_owned()), None);
}
