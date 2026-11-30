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
