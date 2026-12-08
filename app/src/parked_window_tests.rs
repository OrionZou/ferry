use warpui::WindowId;

use super::*;

#[test]
fn a_closed_window_is_parked_unless_its_last_tab_was_closed() {
    let window = WindowId::new();
    assert!(should_park(window));

    close_on_purpose(window);
    assert!(!should_park(window));
    // The mark is used once: closing the window later parks it again.
    assert!(should_park(window));
}

#[test]
fn closing_one_window_on_purpose_leaves_others_alone() {
    let (closed, other) = (WindowId::new(), WindowId::new());
    close_on_purpose(closed);
    assert!(should_park(other));
    assert!(!should_park(closed));
}
