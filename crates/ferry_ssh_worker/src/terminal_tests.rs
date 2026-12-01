use super::*;

#[test]
fn tracks_the_alternate_screen_across_chunks() {
    let mut tracker = AltScreenTracker::default();
    tracker.observe(b"hello \x1b[?104");
    assert!(!tracker.is_active());
    tracker.observe(b"9h vim");
    assert!(tracker.is_active());
    tracker.observe(b"\x1b[?1049l$ ");
    assert!(!tracker.is_active());
    tracker.observe(b"\x1b[?47h");
    assert!(tracker.is_active());
}

#[test]
fn link_state_sequences_are_private_oscs() {
    assert_eq!(
        link_state_sequence(LinkState::Up, "main"),
        "\x1b]6973;link=up;session=main\x07"
    );
    assert_eq!(
        link_state_sequence(LinkState::Down, "main"),
        "\x1b]6973;link=down;session=main\x07"
    );
    assert_eq!(
        link_state_sequence(LinkState::Off, "main"),
        "\x1b]6973;link=off\x07"
    );
}
