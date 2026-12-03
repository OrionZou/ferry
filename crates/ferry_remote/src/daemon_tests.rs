use super::ClientSizes;

#[test]
fn reported_size_is_taken() {
    let mut sizes = ClientSizes::default();
    assert_eq!(sizes.reported("mac", (120, 40)), Some((120, 40)));
    assert_eq!(sizes.reported("mac", (0, 40)), None);
}

#[test]
fn typing_client_gets_its_size_back() {
    let mut sizes = ClientSizes::default();
    sizes.reported("mac", (120, 40));
    // Another device attaches and its wider size is set.
    sizes.reported("desktop", (200, 50));
    assert_eq!(sizes.typed("mac", Some((200, 50))), Some((120, 40)));
    // Typing again changes nothing once the size is the mac's.
    assert_eq!(sizes.typed("mac", Some((120, 40))), None);
    assert_eq!(sizes.typed("desktop", Some((120, 40))), Some((200, 50)));
}

#[test]
fn client_without_a_size_changes_nothing() {
    let sizes = ClientSizes::default();
    assert_eq!(sizes.typed("unknown", Some((80, 24))), None);
}
