use super::*;

fn flood(lines: usize) -> Vec<u8> {
    let mut data = Vec::new();
    for i in 0..lines {
        data.extend_from_slice(format!("F{i:09} {}\n", "x".repeat(60)).as_bytes());
    }
    data
}

#[test]
fn little_output_is_not_skipped() {
    assert_eq!(plan(&flood(10), 0, false), None);
}

#[test]
fn skips_to_a_line_near_the_end() {
    let data = flood(2000);
    let plan = plan(&data, 1000, false).unwrap();
    let cut = (plan.to - 1000) as usize;
    assert!(data.len() - cut <= KEPT_TAIL);
    assert!(data.len() - cut > KEPT_TAIL / 2);
    assert_eq!(data[cut - 1], b'\n');
    assert_eq!(plan.replacement, b"\r\n");
    assert!(!plan.alt_screen);
}

#[test]
fn keeps_state_but_not_drawing() {
    let mut data = Vec::new();
    data.extend_from_slice(b"\x1b]0;title\x07");
    data.extend_from_slice(b"\x1bP$d{\"hook\":\"x\"}\x1b\\");
    data.extend_from_slice(b"\x1b[?2004h\x1b(0\x1b[2;20r\x1b[31mred\x1b[0m\x1b[1;32m");
    data.extend_from_slice(b"\x1b[5;5H\x1b[2J\x1b[K");
    data.extend_from_slice(&flood(1000));
    let plan = plan(&data, 0, false).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&plan.replacement),
        "\x1b]0;title\x07\x1bP$d{\"hook\":\"x\"}\x1b\\\x1b[?2004h\x1b(0\x1b[2;20r\x1b[0m\x1b[1;32m\r\n"
    );
}

#[test]
fn notices_the_alternate_screen() {
    let mut data = b"\x1b[?1049h".to_vec();
    for _ in 0..2000 {
        data.extend_from_slice(b"\x1b[3;1Hframe of a full-screen program\x1b[K");
    }
    let plan = plan(&data, 0, false).unwrap();
    assert!(plan.alt_screen);
    assert_eq!(plan.replacement, b"\x1b[?1049h");

    let mut data = b"\x1b[?1049l".to_vec();
    data.extend_from_slice(&flood(1000));
    assert!(!super::plan(&data, 0, true).unwrap().alt_screen);
}

#[test]
fn never_cuts_inside_a_sequence() {
    // One huge OSC at the end: no ground state after the wanted point but its end.
    let mut data = flood(1000);
    data.extend_from_slice(b"\x1b]2;");
    data.extend_from_slice(&[b'a'; 4000]);
    data.extend_from_slice(b"\x07tail\n");
    let plan = plan(&data, 0, false).unwrap();
    let cut = plan.to as usize;
    assert_eq!(&data[cut..], b"tail\n");
    assert!(plan.replacement.starts_with(b"\x1b]2;aaa"));
}

#[test]
fn interrupt_keys() {
    assert!(is_interrupt(b"\x03"));
    assert!(is_interrupt(b"ab\x1a"));
    assert!(!is_interrupt(b"hello\r"));
}

#[test]
fn skips_what_the_log_dropped_keeping_its_state() {
    let mut evicted = Scanner::new(0, false);
    // Before the client's position: already applied, not sent again.
    evicted.feed_all(b"\x1b]0;old title\x07");
    let from = 14;
    evicted.feed_all(b"\x1bP$d{\"hook\":\"precmd\"}\x1b\\\x1b[?2004h");
    evicted.feed_all(&flood(100));
    let start = 14 + 23 + 8 + 100 * 72;
    let data = flood(1000);
    let plan = plan_after_eviction(&evicted, from, start, &data);
    assert_eq!(
        String::from_utf8_lossy(&plan.replacement),
        "\x1bP$d{\"hook\":\"precmd\"}\x1b\\\x1b[?2004h\r\n"
    );
    let cut = (plan.to - start) as usize;
    assert!(data.len() - cut <= KEPT_TAIL);

    // Little in the log: only the dropped part is skipped.
    let plan = plan_after_eviction(&evicted, from, start, b"tail\n");
    assert_eq!(plan.to, start);
}
