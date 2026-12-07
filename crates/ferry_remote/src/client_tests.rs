use std::time::{Duration, Instant};

use super::{OutputHold, HOLD_MAX, HOLD_QUIET};

#[test]
fn holds_nothing_until_started() {
    let hold = OutputHold::default();
    assert!(!hold.is_holding());
    assert_eq!(hold.deadline(), None);
}

#[test]
fn releases_once_output_pauses() {
    let start = Instant::now();
    let mut hold = OutputHold::default();
    hold.start(start);
    let later = start + Duration::from_millis(100);
    hold.push(b"first ", later);
    hold.push(b"second", later);
    // Each piece of output moves the release a pause further.
    assert_eq!(hold.deadline(), Some(later + HOLD_QUIET));
    assert_eq!(hold.held_len(), 12);
    assert_eq!(hold.release(), b"first second");
    assert!(!hold.is_holding());
    assert_eq!(hold.held_len(), 0);
}

#[test]
fn releases_after_the_limit_while_output_keeps_coming() {
    let start = Instant::now();
    let mut hold = OutputHold::default();
    hold.start(start);
    // A program that never pauses, such as one showing a spinner.
    let mut now = start;
    while now < start + HOLD_MAX + Duration::from_secs(1) {
        hold.push(b".", now);
        now += Duration::from_millis(50);
    }
    assert_eq!(hold.deadline(), Some(start + HOLD_MAX));
}

#[test]
fn without_output_releases_after_one_pause() {
    let start = Instant::now();
    let mut hold = OutputHold::default();
    hold.start(start);
    assert_eq!(hold.deadline(), Some(start + HOLD_QUIET));
    assert!(hold.release().is_empty());
}
