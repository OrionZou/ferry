use super::*;

#[test]
fn passes_output_on_without_integration_sequences() {
    let mut log = OutputLog::new();
    let out = log.push(b"a\x1bP$d7b7d\x1b\\b\x1b]9278;k;C\x07c");
    assert_eq!(out, b"abc");
    assert_eq!(log.snapshot(), b"abc");
}

#[test]
fn starts_a_share_at_a_line_and_on_the_alternate_screen() {
    let mut log = OutputLog::new();
    log.push(b"\x1b[?1049h");
    let line = vec![b'x'; 999];
    for _ in 0..(3 * KEPT_BYTES / 1000) {
        log.push(&line);
        log.push(b"\n");
    }
    let snapshot = log.snapshot();
    assert!(snapshot.len() <= KEPT_BYTES + 8);
    assert!(snapshot.starts_with(b"\x1b[?1049hxxx"));

    log.push(b"\x1b[?1049l$ ");
    assert!(!log.snapshot().starts_with(b"\x1b[?1049h"));
}
